/**
 * Tests for the TS scalar expression runner (AST → JS lowering)
 */

import { describe, it, expect } from 'vitest'
import {
  compileExpression,
  evaluateExpression,
  UnevaluableOperatorError,
  UnloweredOperatorError,
} from './codegen.js'
import type { Expr } from './types.js'

describe('compileExpression / evaluateExpression — TS scalar runner', () => {
  // Migrated from expression.test.ts under esm-3r4: this is the
  // sanctioned TS in-process evaluator (AGENTS.md "Official per-binding
  // runners"). The runner walks canonical-form AST generically — no
  // per-rule-shape dispatch.
  const bindings = new Map<string, number>([
    ['x', 2],
    ['y', 3],
    ['pi', Math.PI],
  ])

  it('returns numbers as-is', () => {
    expect(evaluateExpression(42, bindings)).toBe(42)
  })

  it('resolves bound variables', () => {
    expect(evaluateExpression('x', bindings)).toBe(2)
    expect(evaluateExpression('y', bindings)).toBe(3)
  })

  it('throws for unbound variables', () => {
    expect(() => evaluateExpression('z', bindings)).toThrow('Unbound variable: z')
  })

  it('compileExpression returns a reusable closure', () => {
    const expr: Expr = { op: '+', args: ['x', 'y'] }
    const fn = compileExpression(expr)
    expect(fn(bindings)).toBe(5)
    const otherBindings = new Map<string, number>([
      ['x', 10],
      ['y', 20],
    ])
    expect(fn(otherBindings)).toBe(30)
  })

  describe('arithmetic operations', () => {
    it('evaluates addition', () => {
      const expr: Expr = { op: '+', args: ['x', 'y', 5] }
      expect(evaluateExpression(expr, bindings)).toBe(10)
    })

    it('folds n-ary + and * left, in the order written (esm-spec §4.2)', () => {
      const b = new Map<string, number>([
        ['big', 1e16],
        ['nbig', -1e16],
        ['one', 1],
        ['nz', -0],
      ])
      expect(evaluateExpression({ op: '+', args: ['big', 'nbig', 'one'] }, b)).toBe(1)
      expect(evaluateExpression({ op: '+', args: ['big', 'one', 'nbig'] }, b)).toBe(0)
      expect(evaluateExpression({ op: '+', args: [0.1, 0.2, 0.3] }, b)).toBe(0.6000000000000001)
      expect(evaluateExpression({ op: '*', args: [0.1, 3, 0.3] }, b)).toBe(0.09000000000000001)
      expect(Object.is(evaluateExpression({ op: '+', args: ['nz'] }, b), -0)).toBe(true)
      expect(Object.is(evaluateExpression({ op: '+', args: ['nz', 'nz'] }, b), -0)).toBe(true)
    })

    it('evaluates subtraction', () => {
      const expr: Expr = { op: '-', args: [10, 'x'] }
      expect(evaluateExpression(expr, bindings)).toBe(8)
    })

    it('evaluates unary minus', () => {
      const expr: Expr = { op: '-', args: ['x'] }
      expect(evaluateExpression(expr, bindings)).toBe(-2)
    })

    it('evaluates multiplication', () => {
      const expr: Expr = { op: '*', args: ['x', 'y'] }
      expect(evaluateExpression(expr, bindings)).toBe(6)
    })

    it('evaluates division', () => {
      const expr: Expr = { op: '/', args: [6, 'x'] }
      expect(evaluateExpression(expr, bindings)).toBe(3)
    })

    it('evaluates exponentiation', () => {
      const expr: Expr = { op: '^', args: ['x', 'y'] }
      expect(evaluateExpression(expr, bindings)).toBe(8)
    })
  })

  describe('mathematical functions', () => {
    it('evaluates exp', () => {
      expect(evaluateExpression({ op: 'exp', args: [0] }, bindings)).toBe(1)
    })

    it('evaluates log', () => {
      expect(evaluateExpression({ op: 'log', args: [Math.E] }, bindings)).toBeCloseTo(1)
    })

    it('evaluates sqrt', () => {
      expect(evaluateExpression({ op: 'sqrt', args: [4] }, bindings)).toBe(2)
    })

    it('evaluates trig functions', () => {
      expect(evaluateExpression({ op: 'sin', args: [0] }, bindings)).toBe(0)
      expect(evaluateExpression({ op: 'cos', args: [0] }, bindings)).toBe(1)
    })

    it('evaluates n-ary min/max', () => {
      expect(evaluateExpression({ op: 'min', args: ['x', 'y', 1] }, bindings)).toBe(1)
      expect(evaluateExpression({ op: 'max', args: ['x', 'y', 1] }, bindings)).toBe(3)
    })

    it('rejects min/max with fewer than 2 args (esm-spec §4.2)', () => {
      // esm-2is — n-ary arity ≥ 2
      expect(() => evaluateExpression({ op: 'min', args: ['x'] }, bindings)).toThrow(
        'min requires at least 2 arguments',
      )
      expect(() => evaluateExpression({ op: 'max', args: ['x'] }, bindings)).toThrow(
        'max requires at least 2 arguments',
      )
    })
  })

  describe('comparison and logical operations', () => {
    it('evaluates comparisons', () => {
      expect(evaluateExpression({ op: '>', args: ['y', 'x'] }, bindings)).toBe(1)
      expect(evaluateExpression({ op: '<', args: ['y', 'x'] }, bindings)).toBe(0)
      expect(evaluateExpression({ op: '==', args: ['x', 2] }, bindings)).toBe(1)
    })

    it('evaluates logical operations', () => {
      expect(evaluateExpression({ op: 'and', args: [1, 1] }, bindings)).toBe(1)
      expect(evaluateExpression({ op: 'and', args: [1, 0] }, bindings)).toBe(0)
      expect(evaluateExpression({ op: 'or', args: [0, 1] }, bindings)).toBe(1)
      expect(evaluateExpression({ op: 'not', args: [0] }, bindings)).toBe(1)
    })

    it('evaluates ifelse', () => {
      expect(evaluateExpression({ op: 'ifelse', args: [1, 'x', 'y'] }, bindings)).toBe(2)
      expect(evaluateExpression({ op: 'ifelse', args: [0, 'x', 'y'] }, bindings)).toBe(3)
    })
  })

  describe('error handling', () => {
    it('returns IEEE 754 values at poles and outside the domain (esm-spec §4.2)', () => {
      const ev = (op: string, ...args: number[]) =>
        evaluateExpression({ op, args } as any, bindings)
      expect(ev('/', 1, 0)).toBe(Infinity)
      expect(ev('/', -1, 0)).toBe(-Infinity)
      expect(evaluateExpression({ op: '/', args: [1, { op: '-', args: [0] }] }, bindings)).toBe(
        -Infinity,
      )
      expect(ev('/', 0, 0)).toBeNaN()
      expect(ev('log', 0)).toBe(-Infinity)
      expect(ev('log', -1)).toBeNaN()
      expect(ev('log10', -1)).toBeNaN()
      expect(ev('sqrt', -1)).toBeNaN()
      expect(ev('sin', Infinity)).toBeNaN()
      expect(ev('^', 0, -1)).toBe(Infinity)
      expect(ev('^', -1, 0.5)).toBeNaN()
      expect(ev('^', -1, Infinity)).toBe(1)
      expect(ev('^', 1, Infinity)).toBe(1)
      expect(ev('^', 1, Number.NaN)).toBe(1)
      expect(ev('^', Number.NaN, 0)).toBe(1)
    })

    it('throws `unlowered_operator` for an unregistered (open-tier) op', () => {
      // esm-spec §4.2: the op namespace is open, so an op the evaluable-core
      // op-registry does not know is an unlowered rewrite-target (user op or the
      // spatial sugar grad/div/laplacian), not a bespoke "unsupported" case.
      const expr: any = { op: 'godunov_hamiltonian', args: [1] }
      let err: unknown
      try {
        evaluateExpression(expr, bindings)
      } catch (e) {
        err = e
      }
      expect(err).toBeInstanceOf(UnloweredOperatorError)
      expect((err as UnloweredOperatorError).code).toBe('unlowered_operator')
      expect(String(err)).toContain('godunov_hamiltonian')
    })

    it('throws `unevaluable_operator` for a registered but non-scalar op (Pre)', () => {
      // `Pre` IS in the op-registry (evaluable-core, structural) but carries no
      // scalar evaluator, so it is reported as `unevaluable_operator` (esm-spec
      // §9.6.6) — distinct from the unlowered_operator open-tier gate.
      const expr: any = { op: 'Pre', args: ['x'] }
      expect(() => evaluateExpression(expr, bindings)).toThrow(UnevaluableOperatorError)
      expect(() => evaluateExpression(expr, bindings)).toThrow("operator 'Pre'")
    })

    it('rejects unlowered enum nodes', () => {
      const expr: any = { op: 'enum', value: 'foo' }
      expect(() => evaluateExpression(expr, bindings)).toThrow(UnevaluableOperatorError)
    })

    it('rejects array-valued const nodes in scalar position', () => {
      const expr: any = { op: 'const', value: [1, 2, 3] }
      expect(() => evaluateExpression(expr, bindings)).toThrow(
        /array value cannot be evaluated as a scalar/,
      )
    })
  })
})
