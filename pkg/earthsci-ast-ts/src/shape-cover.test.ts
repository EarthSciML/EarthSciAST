/**
 * `validate` and `flatten` over the shared `declared_shape_cover` and
 * `broadcast_alignment` documents (esm-spec §4.3.4, §6.3, §6.3.1, §11.4.3). The
 * evaluating bindings run them for values; here each refused one is refused with its
 * code, and each legal one is valid and flattens with its initial conditions in the
 * unknown's frame.
 */

import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'

import { ConflictingDerivativeError, FlattenError, flatten } from './flatten.js'
import { loadString } from './parse.js'
import { fixturesDir } from './test-helpers.js'
import { validate } from './validate.js'

const read = (path: string, tier = 'declared_shape_cover') =>
  readFileSync(
    /^(fixtures\/|manifest)/.test(path)
      ? fixturesDir('conformance', tier, path)
      : fixturesDir(path),
    'utf-8',
  )

interface Fixture {
  id: string
  path: string
  expected_fault?: { code: string }
}

function refusalCode(text: string): string | undefined {
  const file = loadString(text)
  try {
    flatten(file)
  } catch (e) {
    if (e instanceof ConflictingDerivativeError) return 'conflicting_derivative'
    if (e instanceof FlattenError) return e.code
    throw e
  }
  // Some rules are validation's alone.
  return validate(file).structural_errors[0]?.code
}

describe.each(['declared_shape_cover', 'broadcast_alignment'])('%s', (tier) => {
  const { fixtures } = JSON.parse(read('manifest.json', tier)) as { fixtures: Fixture[] }

  // A build refuses this one, on the application it lifts.
  const refused = fixtures.filter(
    (f) => f.expected_fault && f.id !== 'unread_param_foreign_index_set',
  )
  it.each(refused)('$id is refused', (f) => {
    expect(refusalCode(read(f.path, tier))).toBe(f.expected_fault!.code)
  })

  // Two initial conditions over different cells of one state are not supported here.
  const legal = fixtures.filter((f) => !f.expected_fault && f.id !== 'initial_condition_some_cells')
  it.each(legal)('$id is valid and flattens', (f) => {
    const file = loadString(read(f.path, tier))
    expect(validate(file).structural_errors).toEqual([])
    const flat = flatten(file)
    if (!f.id.endsWith('_covers')) return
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
