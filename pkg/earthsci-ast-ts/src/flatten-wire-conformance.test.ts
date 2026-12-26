/**
 * The flattened system on the wire (`tests/conformance/flatten_wire/`): its
 * equations and field initial conditions with every elementwise application
 * lifted (esm-spec §9.6.11), and every declaration as it was. This binding
 * expands references at load, so it checks the `golden` form directly.
 */
import { describe, expect, it, vi } from 'vitest'
import { loadDocument, loadString } from './parse.js'
import { toJson } from './serialize.js'
import * as objectUtils from './object-utils.js'
import { flatten, type FlattenedSystem } from './flatten.js'
import { loadMountedFixture, numberKinds, readFixture } from './test-helpers.js'

const TIER = 'conformance/flatten_wire'
const { cases } = JSON.parse(readFixture(`${TIER}/cases.json`)) as {
  cases: Array<{ name: string; fixture: string; golden: string; reloads?: boolean }>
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
  it.each(cases)('$name', ({ fixture, golden, reloads }) => {
    const file = loadMountedFixture(`${TIER}/${fixture}`)
    const want = numberKinds(JSON.parse(readFixture(`${TIER}/${golden}`)))
    expect(numberKinds(wireForm(flatten(file)))).toEqual(want)
    if (!reloads) return
    expect(numberKinds(wireForm(flatten(loadString(toJson(file)))))).toEqual(want)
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

it('records a deeply shared transform without traversing its full expansion', () => {
  let transform: unknown = 'A.x'
  for (let i = 0; i < 36; i++) transform = apply('twice', transform)
  const file = loadDocument({
    ...document,
    models: {
      A: { variables: { x }, equations: [] },
      B: {
        variables: { x },
        operators: { twice: { params: ['p'], body: { op: '+', args: ['p', 'p'] } } },
        equations: [],
      },
    },
    coupling: [{ type: 'variable_map', from: 'A.x', to: 'B.x', transform }],
  })
  expect(JSON.parse(toJson(file)).coupling[0].transform).toEqual(transform)
})

it('restores multiple transforms into one operator dictionary per receiver', () => {
  const file = loadMountedFixture(`${TIER}/fixtures/transform_application.esm`)
  const writes = vi.spyOn(objectUtils, 'setOwn')
  try {
    const saved = JSON.parse(toJson(file))
    expect(Object.keys(saved.models.B.operators).sort()).toEqual(['id', 'weighted'])
    const targets = writes.mock.calls
      .filter(([, key]) => key === 'id' || key === 'weighted')
      .map(([target]) => target)
    expect(new Set(targets).size).toBe(1)
    expect(file.models?.B).not.toHaveProperty('operators')
  } finally {
    writes.mockRestore()
  }
})
