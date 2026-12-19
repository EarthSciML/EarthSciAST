/**
 * esm-spec §4.2 `sign`: -1 below zero, +1 above, a zero returns itself and NaN
 * stays NaN.
 */

import { describe, expect, it } from 'vitest'
import { evaluateExpression } from './codegen.js'
import type { Expr } from './types.js'

const ev = (x: number): number => evaluateExpression({ op: 'sign', args: [x] } as Expr, new Map())

describe('sign', () => {
  it('keeps the sign of a zero and propagates NaN', () => {
    expect(Object.is(ev(-0), -0)).toBe(true)
    expect(Object.is(ev(0), 0)).toBe(true)
    expect(ev(Number.NaN)).toBeNaN()
    expect(ev(-2.5)).toBe(-1)
    expect(ev(Number.POSITIVE_INFINITY)).toBe(1)
  })
})
