/**
 * The intermediate equations of an operator model (esm-spec §6.4): what `_var`
 * stands for, and where the instances of an intermediate can be read.
 */

import { describe, expect, it } from 'vitest'
import { flatten, loadString } from './index'

const D = (name: string) => ({ op: 'D', args: [name], wrt: 't' })
const overCells = (body: unknown) => ({
  op: 'faq',
  args: [],
  expr: body,
  output_idx: ['i'],
  ranges: { i: [1, 2] },
})

describe('`_var` stands for the ODE states of the target only (esm-spec §6.4)', () => {
  function document(extra: { variable: Record<string, unknown>; equation: unknown }) {
    return loadString(
      JSON.stringify({
        esm: '2.7.0',
        metadata: { name: 'ode_states_only' },
        index_sets: { x: { kind: 'interval', size: 2 } },
        models: {
          Chem: {
            variables: { a: { type: 'unknown', default: 1 }, ...extra.variable },
            equations: [{ lhs: D('a'), rhs: { op: '-', args: ['a'] } }, extra.equation],
          },
          Adv: {
            variables: { u: { type: 'parameter', default: 0.5 } },
            equations: [{ lhs: D('_var'), rhs: { op: '*', args: ['u', '_var'] } }],
          },
        },
        coupling: [{ type: 'operator_compose', systems: ['Chem', 'Adv'] }],
      }),
    )
  }

  // It used to stand for `Chem.h` too: the operator then wrote a second
  // equation for it, refused with `equation_count_mismatch`.
  it('not for an algebraic unknown', () => {
    const flat = flatten(
      document({
        variable: { h: { type: 'unknown', default: 1 } },
        equation: { lhs: 0, rhs: { op: '-', args: ['h', 'a'] } },
      }),
    )
    expect(flat.equations).toHaveLength(2)
    expect(Object.keys(flat.algebraicVariables)).toEqual(['Chem.h'])
  })

  // It used to stand for `Chem.m` too, which is in `stateVariables` as well:
  // `m[i] = i a` silently became `D(m) = i a + u m`.
  it('not for an arrayed observed', () => {
    const flat = flatten(
      document({
        variable: { m: { type: 'unknown', shape: ['x'] } },
        equation: {
          lhs: overCells({ op: 'index', args: ['m', 'i'] }),
          rhs: overCells({ op: '*', args: ['i', 'a'] }),
        },
      }),
    )
    expect(flat.equations).toHaveLength(2)
    expect(Object.keys(flat.observedVariables)).toEqual(['Chem.m'])
    expect(flat.equations[1]!.lhs).toEqual(overCells({ op: 'index', args: ['Chem.m', 'i'] }))
  })
})
