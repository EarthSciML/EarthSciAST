/**
 * The flattened system on the wire (`tests/conformance/flatten_wire/`): its
 * equations and field initial conditions with every elementwise application
 * lifted (esm-spec §9.6.11), and every declaration as it was. This binding
 * expands references at load, so it checks the `golden` form directly.
 */
import { describe, expect, it } from 'vitest'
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
