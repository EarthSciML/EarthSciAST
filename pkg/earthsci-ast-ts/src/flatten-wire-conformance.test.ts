/**
 * The flattened system on the wire (`tests/conformance/flatten_wire/`): its
 * equations and field initial conditions with every elementwise application
 * lifted (esm-spec §9.6.11), and every declaration as it was. This binding
 * expands references at load, so it checks the `golden` form directly.
 */
import { describe, expect, it } from 'vitest'
import { loadDocument, loadString } from './parse.js'
import { toJson } from './serialize.js'
import { flatten, type FlattenedSystem } from './flatten.js'
import { loadMountedFixture, numberKinds, readFixture } from './test-helpers.js'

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
  it.each(cases)('$name', ({ name, fixture, golden }) => {
    const file = loadMountedFixture(`${TIER}/${fixture}`)
    const want = numberKinds(JSON.parse(readFixture(`${TIER}/${golden}`)))
    expect(numberKinds(wireForm(flatten(file)))).toEqual(want)
    if (!/^(mounted_)?transform_application$/.test(name)) return
    // A saved transform is still an application.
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
