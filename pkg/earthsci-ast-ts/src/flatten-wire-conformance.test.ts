/**
 * The flattened system on the wire (`tests/conformance/flatten_wire/`): its
 * equations and field initial conditions with every elementwise application
 * lifted (esm-spec §9.6.11), and every declaration as it was. This binding
 * expands references at load, so it checks the `golden` form directly.
 */
import { describe, expect, it } from 'vitest'
import { loadDocument } from './parse.js'
import { flatten, type FlattenedSystem } from './flatten.js'
import { loadFixture, numberKinds, readFixture } from './test-helpers.js'

const TIER = 'conformance/flatten_wire'
const { cases } = JSON.parse(readFixture(`${TIER}/cases.json`)) as {
  cases: Array<{ name: string; fixture: string; golden: string }>
}

function wireForm(flat: FlattenedSystem): unknown {
  const shapes: Record<string, string[] | null> = {}
  for (const group of [flat.stateVariables, flat.parameters, flat.observedVariables]) {
    for (const [name, v] of Object.entries(group)) shapes[name] = v.shape ?? null
  }
  return {
    equations: flat.equations.map((eq) => ({ lhs: eq.lhs, rhs: eq.rhs })),
    field_ics: flat.fieldIcs.map((ic) => ({ target: ic.state, rhs: ic.expr })),
    shapes,
  }
}

describe('flatten_wire goldens', () => {
  it.each(cases)('$name', ({ fixture, golden }) => {
    const flat = flatten(loadFixture(`${TIER}/${fixture}`))
    expect(numberKinds(wireForm(flat))).toEqual(
      numberKinds(JSON.parse(readFixture(`${TIER}/${golden}`))),
    )
  })
})

const x = { type: 'parameter', shape: ['lev'], default: [1, 2] }
const y = { type: 'unknown' }
const document = {
  esm: '2.6.0',
  metadata: { name: 'Lift' },
  index_sets: { lev: { kind: 'interval', size: 2 } },
}
const apply = (name: string, p: unknown) => ({
  op: 'apply_operator',
  args: [],
  name,
  bindings: { p },
})
const gather = (name: string) => ({ op: 'index', args: [name, '_p0'] })
const lifted = (expr: unknown) => ({
  op: 'faq',
  args: [],
  output_idx: ['_p0'],
  ranges: { _p0: { from: 'lev' } },
  expr,
})

it('lifts bare identity expansions only at applied positions', () => {
  const id = apply('id', 'x')
  const flat = flatten(
    loadDocument({
      ...document,
      models: {
        M: {
          variables: { x, y, z: y, plain: y },
          operators: { id: { params: ['p'], body: 'p' } },
          equations: [
            { lhs: 'y', rhs: id },
            { lhs: 'z', rhs: { op: '+', args: [id, 'x'] } },
            { lhs: 'plain', rhs: 'x' },
          ],
        },
      },
    }),
  )
  expect(flat.equations.map((eq) => eq.rhs)).toEqual([
    lifted(gather('M.x')),
    lifted({ op: '+', args: [gather('M.x'), gather('M.x')] }),
    'M.x',
  ])
})

it('lifts a reduction in a variable_map expression transform', () => {
  const reduction = {
    op: 'faq',
    args: [],
    output_idx: [],
    ranges: { k: { from: 'lev' } },
    expr: { op: '*', args: ['p', 'k'] },
  }
  const flat = flatten(
    loadDocument({
      ...document,
      models: {
        A: { variables: { x }, equations: [] },
        B: {
          variables: { y: { type: 'parameter', shape: ['lev'] } },
          equations: [],
          operators: { sum: { params: ['p'], body: reduction } },
        },
      },
      coupling: [{ type: 'variable_map', from: 'A.x', to: 'B.y', transform: apply('sum', 'A.x') }],
    }),
  )
  expect(flat.equations[0]!.rhs).toEqual(
    lifted({ ...reduction, expr: { op: '*', args: [gather('A.x'), 'k'] } }),
  )
})

it('preserves shared subtrees when lifting nested applications', () => {
  let rhs: unknown = 'x'
  for (let i = 0; i < 8; i++) rhs = apply('twice', rhs)
  const flat = flatten(
    loadDocument({
      ...document,
      models: {
        M: {
          variables: { x, y },
          operators: { twice: { params: ['p'], body: { op: '+', args: ['p', 'p'] } } },
          equations: [{ lhs: 'y', rhs }],
        },
      },
    }),
  )
  const { expr } = flat.equations[0]!.rhs as { expr: { args: unknown[] } }
  expect(expr.args[0]).toBe(expr.args[1])
})

it('lifts a variable_map identity application as an observed equation', () => {
  const flat = flatten(
    loadDocument({
      ...document,
      models: {
        A: { variables: { x }, equations: [] },
        B: {
          variables: { y: { type: 'parameter', shape: ['lev'] } },
          equations: [],
          operators: { id: { params: ['p'], body: 'p' } },
        },
      },
      coupling: [{ type: 'variable_map', from: 'A.x', to: 'B.y', transform: apply('id', 'A.x') }],
    }),
  )
  expect(flat.observedVariables['B.y']).toBeDefined()
  expect(flat.equations[0]).toMatchObject({ lhs: 'B.y', rhs: lifted(gather('A.x')) })
})

it('shares nested arguments across sibling reductions binding the same name', () => {
  const sum = () => ({
    op: 'faq',
    args: [],
    output_idx: [],
    ranges: { k: { from: 'lev' } },
    expr: 'p',
  })
  const body = { op: '+', args: [sum(), sum()] }
  const flat = flatten(
    loadDocument({
      ...document,
      models: {
        M: {
          variables: { x, y },
          operators: { twice: { params: ['p'], body } },
          equations: [{ lhs: 'y', rhs: apply('twice', apply('twice', 'x')) }],
        },
      },
    }),
  )
  const { expr } = flat.equations[0]!.rhs as { expr: { args: { expr: unknown }[] } }
  expect(expr.args[0]!.expr).toBe(expr.args[1]!.expr)
})
