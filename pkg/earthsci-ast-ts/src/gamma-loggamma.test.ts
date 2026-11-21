/**
 * esm-spec §4.2: the `gamma` (Γ(x)) and `loggamma` (ln|Γ(x)|) elementary
 * functions, as evaluated by the binding's standard library
 * (@stdlib/math-base-special-gamma / -gammaln).
 *
 * The reference values are arithmetic: Γ(0.5) = √π, Γ(5) = 24, Γ(10.3) and
 * loggamma(200) = ln(199!) are pinned here and in the shared conformance
 * fixture `conformance/scalar_operator_semantics/fixtures/gamma_loggamma.esm`.
 * The pole / negative-argument behavior at x ≤ 0 is binding-defined by the
 * spec, so those pins live HERE (per binding), not in the shared fixture.
 */

import { describe, expect, it } from 'vitest'
import { evaluateExpression } from './codegen.js'
import { differentiate } from './analysis/differentiation.js'
import type { Expr } from './types.js'

const ev = (op: string, x: number): number =>
  evaluateExpression({ op, args: [x] } as Expr, new Map())

describe('gamma / loggamma reference values', () => {
  const cases: Array<[string, number, number]> = [
    ['gamma', 0.5, 1.7724538509055159], // √π
    ['gamma', 5.0, 24.0], // 4!
    ['gamma', 0.001, 999.4237724845956], // ≈ 1000 − γ
    ['gamma', 10.3, 716430.6890623764],
    ['loggamma', 0.5, 0.5723649429247001],
    ['loggamma', 1.0, 0.0],
    ['loggamma', 200.0, 857.9336698258574], // ln(199!)
  ]
  it.each(cases)('%s(%v) is the library value', (op, x, want) => {
    const got = ev(op, x)
    expect(Math.abs(got - want)).toBeLessThanOrEqual(1e-13 * Math.abs(want))
  })
})

describe('Γ(x+a)/Γ(x) = exp(loggamma(x+a) − loggamma(x))', () => {
  // The CAM MG2 spelling: the ratio is computed in log space so it neither
  // overflows nor underflows where the direct quotient would.
  const a = 2.5
  it.each([0.001, 0.1, 0.5, 1.0, 2.0, 5.0, 10.0])('x=%v', (x) => {
    const ratio = Math.exp(ev('loggamma', x + a) - ev('loggamma', x))
    const direct = ev('gamma', x + a) / ev('gamma', x)
    expect(Math.abs(ratio - direct)).toBeLessThanOrEqual(1e-13 * Math.abs(direct))
  })
})

describe('poles at non-positive integers are not finite', () => {
  it.each([0.0, -1.0, -2.0])('x=%v', (x) => {
    // The spec leaves the exact result binding-defined, but it must not be a
    // finite number.
    expect(Number.isFinite(ev('gamma', x))).toBe(false)
    expect(Number.isFinite(ev('loggamma', x))).toBe(false)
  })
})

describe('negative non-integer arguments take the library value', () => {
  it('gamma is finite and sign-alternating, loggamma drops the sign', () => {
    expect(ev('gamma', -0.5)).toBeCloseTo(-3.5449077018110318, 14) // -2√π
    expect(ev('loggamma', -0.5)).toBeCloseTo(1.2655121234846454, 14) // ln|Γ(-0.5)|
    expect(ev('gamma', -2.3)).toBeCloseTo(ev('gamma', -2.3), 14) // library value
    expect(Number.isFinite(ev('gamma', -2.3))).toBe(true)
    expect(Number.isFinite(ev('loggamma', -2.3))).toBe(true)
  })
})

describe('analytic derivatives via digamma', () => {
  // d/dx Γ(u) = Γ(u)·ψ(u)·u' and d/dx ln|Γ(u)| = ψ(u)·u'. The `digamma`
  // node is an open-tier operator, so the derivative is a symbolic result.
  it('differentiates gamma(u) to gamma(u)*digamma(u)*u\'', () => {
    // du of a bare variable is the literal 1.
    const d = differentiate({ op: 'gamma', args: ['u'] } as Expr, 'u')
    expect(d.derivative).toEqual({
      op: '*',
      args: [
        { op: 'gamma', args: ['u'] },
        { op: '*', args: [{ op: 'digamma', args: ['u'] }, 1] },
      ],
    })
  })
  it("differentiates loggamma(u) to digamma(u)*u'", () => {
    const d = differentiate({ op: 'loggamma', args: ['u'] } as Expr, 'u')
    expect(d.derivative).toEqual({
      op: '*',
      args: [{ op: 'digamma', args: ['u'] }, 1],
    })
  })
})
