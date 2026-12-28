import { describe, it, expect } from 'vitest'
import type { EsmFile, Model, Expr, DiscreteEventTrigger } from './index.js'
import { SCHEMA_VERSION } from './index.js'

describe('ESM Format Types', () => {
  it('should have correct schema version', () => {
    // esm-spec §6.3.1: the unified variable model arrives at esm 1.0.0; the
    // top-level `solver` block (§2.2) takes the format to 1.1.0, declared
    // `units` on a `const` node (§4.8.5) to 1.2.0, and `solver.external`
    // (§2.2.6) and `solver.time_span` (§2.2.7) to 1.3.0, and the removal of
    // `fn`, `function_tables` / `table_lookup`, `skolem`, `rank`, `argmin`,
    // `argmax` and the geometry ops to 2.0.0, and `lb` / `ub` bounds on a
    // model variable (§6.3.2) to 2.1.0, and the widened pointwise lift (§10.5)
    // to 2.2.0, and the deprecated `neg` / `pow` (§4.2), the canonical unit
    // spelling (§4.8.2) and the Markdown / Typst source formats (§1.2) to
    // 2.3.0, and the removal of `grad`, `div` and `laplacian` to 2.4.0, and
    // generalized `ic` equations to 2.5.0, and the special functions to 2.6.0,
    // and variable bounds in the expression form to 2.7.0, and the declared
    // axes of `_var` to 2.8.0. The
    // embedded schema `$id` (and
    // therefore SCHEMA_VERSION) tracks it. The npm package version is a
    // different number and lives in LIBRARY_VERSION.
    expect(SCHEMA_VERSION).toBe('2.8.0')
  })

  it('should handle Expr type correctly', () => {
    // Test that Expr can be number, string, or ExprNode
    const numberExpr: Expr = 42
    const stringExpr: Expr = 'temperature'
    const nodeExpr: Expr = {
      op: '+',
      args: [1, 'x'],
    }

    expect(typeof numberExpr).toBe('number')
    expect(typeof stringExpr).toBe('string')
    expect(typeof nodeExpr).toBe('object')
  })

  it('should handle DiscreteEventTrigger discriminated union', () => {
    // Test different trigger types
    const conditionTrigger: DiscreteEventTrigger = {
      type: 'condition',
      expression: 'temperature > 100',
    }

    const periodicTrigger: DiscreteEventTrigger = {
      type: 'periodic',
      interval: 3600,
    }

    const presetTrigger: DiscreteEventTrigger = {
      type: 'preset_times',
      times: [0, 3600, 7200],
    }

    expect(conditionTrigger.type).toBe('condition')
    expect(periodicTrigger.type).toBe('periodic')
    expect(presetTrigger.type).toBe('preset_times')
  })

  it('should handle basic Model structure', () => {
    const model: Partial<Model> = {
      variables: {},
      equations: [],
    }

    expect(typeof model.variables).toBe('object')
    expect(Array.isArray(model.equations)).toBe(true)
  })

  it('should handle EsmFile structure', () => {
    const esmFile: Partial<EsmFile> = {
      esm: '0.1.0',
      metadata: {
        name: 'Test Model',
        authors: ['Test Author'],
      },
    }

    expect(esmFile.esm).toBe('0.1.0')
    expect(esmFile.metadata?.name).toBe('Test Model')
  })
})
