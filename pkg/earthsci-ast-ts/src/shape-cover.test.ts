/**
 * `flatten` over the shared `declared_shape_cover` documents (esm-spec §6.3
 * `shape`, §4.3.1, §11.4.3). The evaluating bindings run them for values; here
 * each refused one is refused with its code, and each legal one flattens with
 * its initial conditions in the unknown's frame.
 */

import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'

import { ConflictingDerivativeError, FlattenError, flatten } from './flatten.js'
import { loadString } from './parse.js'
import { fixturesDir } from './test-helpers.js'
import { validate } from './validate.js'

const read = (path: string) =>
  readFileSync(fixturesDir('conformance', 'declared_shape_cover', path), 'utf-8')

interface Fixture {
  id: string
  path: string
  expected_fault?: { code: string }
}

const { fixtures } = JSON.parse(read('manifest.json')) as {
  fixtures: Fixture[]
}

const flattenFixture = (f: Fixture) => flatten(loadString(read(f.path)))

function refusalCode(f: Fixture): string | undefined {
  try {
    flattenFixture(f)
  } catch (e) {
    if (e instanceof ConflictingDerivativeError) return 'conflicting_derivative'
    if (e instanceof FlattenError) return e.code
    throw e
  }
  return undefined
}

describe('declared_shape_cover', () => {
  it.each(fixtures.filter((f) => f.expected_fault))('$id is refused', (f) => {
    expect(refusalCode(f)).toBe(f.expected_fault!.code)
  })

  it.each(fixtures.filter((f) => f.id.endsWith('_covers')))('$id flattens', (f) => {
    const flat = flattenFixture(f)
    for (const { expr } of flat.fieldIcs) {
      const { op, output_idx: outputs } = expr as { op?: string; output_idx?: unknown[] }
      if (op === 'faq') expect(outputs).toHaveLength(2)
    }
  })
})

it('validates the shape of a solved initialization equation', () => {
  const file = loadString(read('fixtures/initial_condition_solved_long.esm'))
  expect(validate(file).structural_errors).toContainEqual(
    expect.objectContaining({
      code: 'array_shape_mismatch',
      path: '/models/InitialConditionSolvedLong/equations/3/rhs',
    }),
  )
})
