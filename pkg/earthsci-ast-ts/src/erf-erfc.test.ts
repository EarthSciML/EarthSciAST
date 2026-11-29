/**
 * esm-spec §4.2: the `erf` (error function) and `erfc` (complementary error
 * function) elementary functions, as evaluated by the binding's standard
 * library (@stdlib/math-base-special-erf / -erfc).
 *
 * The reference values are arithmetic: erf(0.5) = 0.5204998778130465…,
 * erf(2) = 0.9953222650189527…, and erfc(10) = 2.0884875837625446…e−45 are
 * pinned here and in the shared conformance fixture
 * `conformance/scalar_operator_semantics/fixtures/erf_erfc.esm`. Unlike
 * `gamma` there is no binding-defined behavior at x ≤ 0: both functions are
 * defined for every real argument, with erf(−x) = −erf(x) and
 * erfc(−x) = 2 − erfc(x).
 */

import { describe, expect, it } from 'vitest'
import { evaluateExpression } from './codegen.js'
import { differentiate } from './analysis/differentiation.js'
import type { Expr } from './types.js'

const ev = (op: string, x: number): number =>
  evaluateExpression({ op, args: [x] } as Expr, new Map())

describe('erf / erfc reference values', () => {
  const cases: Array<[string, number, number]> = [
    ['erf', 0.5, 0.5204998778130465],
    ['erf', 1.0, 0.8427007929497148],
    ['erf', 2.0, 0.9953222650189527],
    ['erf', 0.001, 0.0011283787909692363],
    ['erfc', 0.5, 0.4795001221869535],
    ['erfc', 1.0, 0.15729920705028516],
    ['erfc', 10.0, 2.0884875837625446e-45], // the tail
  ]
  it.each(cases)('%s(%v) is the library value', (op, x, want) => {
    const got = ev(op, x)
    expect(Math.abs(got - want)).toBeLessThanOrEqual(1e-13 * Math.abs(want))
  })
})

describe('erf(x) + erfc(x) = 1', () => {
  // The complement identity, and the numerically safe tail: 1 − erfc(10) is
  // exactly 1.0 in doubles while erfc(10) itself is a representable 2.09e−45.
  it.each([0.001, 0.5, 1.0, 2.0, -0.5])('x=%v', (x) => {
    expect(Math.abs(ev('erf', x) + ev('erfc', x) - 1.0)).toBeLessThanOrEqual(1e-15)
  })
  it('the tail does not round away', () => {
    expect(1.0 - ev('erfc', 10.0)).toBe(1.0)
  })
})

describe('symmetry: erf is odd, erfc is its even complement', () => {
  it.each([0.5, 1.0, 2.0, 10.0])('x=%v', (x) => {
    expect(Math.abs(ev('erf', -x) + ev('erf', x))).toBeLessThanOrEqual(
      1e-15 * Math.abs(ev('erf', x)),
    )
    expect(Math.abs(ev('erfc', -x) - (2.0 - ev('erfc', x)))).toBeLessThanOrEqual(1e-15)
  })
})

describe('limits and defined-everywhere', () => {
  it('erf → ±1 and erfc → 0 as |x| → ∞, with no poles anywhere', () => {
    // erfc(27) is below 1e-300; @stdlib underflows to 0, which is the library
    // value, so the pin is the magnitude, not a specific double.
    expect(ev('erf', 27.0)).toBe(1.0)
    expect(ev('erf', -27.0)).toBe(-1.0)
    expect(ev('erfc', 27.0)).toBeLessThan(1e-300)
    expect(ev('erf', 0.0)).toBe(0.0)
    expect(ev('erfc', 0.0)).toBe(1.0)
    // Every real argument, including negative ones, is in domain.
    for (const x of [-10.0, -2.0, -0.5, -0.001]) {
      expect(Number.isFinite(ev('erf', x))).toBe(true)
      expect(Number.isFinite(ev('erfc', x))).toBe(true)
    }
  })
})

describe('analytic derivatives are closed forms', () => {
  // d/dx erf(u) = (2/√π)·e^(−u²)·u' and d/dx erfc(u) = −(2/√π)·e^(−u²)·u'.
  // Unlike the gamma pair (whose derivatives need the digamma function, which
  // the format lacks), these live entirely in the evaluable core.
  it("differentiates erf(u) to (2/sqrt(pi))*exp(-u^2)*u'", () => {
    const d = differentiate({ op: 'erf', args: ['u'] } as Expr, 'u')
    expect(d.derivative).toEqual({
      op: '*',
      args: [
        {
          op: '*',
          args: [
            { op: '/', args: [2, Math.sqrt(Math.PI)] },
            { op: 'exp', args: [{ op: '-', args: [{ op: '^', args: ['u', 2] }] }] },
          ],
        },
        1,
      ],
    })
  })
  it("differentiates erfc(u) to -(2/sqrt(pi))*exp(-u^2)*u'", () => {
    const d = differentiate({ op: 'erfc', args: ['u'] } as Expr, 'u')
    expect(d.derivative).toEqual({
      op: '*',
      args: [
        {
          op: '-',
          args: [
            {
              op: '*',
              args: [
                { op: '/', args: [2, Math.sqrt(Math.PI)] },
                { op: 'exp', args: [{ op: '-', args: [{ op: '^', args: ['u', 2] }] }] },
              ],
            },
          ],
        },
        1,
      ],
    })
  })
})
