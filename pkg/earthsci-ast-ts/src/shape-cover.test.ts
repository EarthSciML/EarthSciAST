/**
 * `validate` and `flatten` over the shared `declared_shape_cover` and
 * `broadcast_alignment` documents (esm-spec §4.3.4, §6.3, §6.3.1, §11.4.3). The
 * evaluating bindings run them for values. Here each structural fault has its
 * code, and valid documents flatten with their initial conditions in the
 * unknown's frame.
 */

import { readFileSync } from 'node:fs'
import { describe, expect, it } from 'vitest'

import { ConflictingDerivativeError, FlattenError, flatten } from './flatten.js'
import { loadString } from './parse.js'
import { InitialCoverage } from './shape-cover.js'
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

  // An executing binding can refuse a structurally valid split definition
  // when building it. TypeScript checks that it still validates and flattens.
  const buildOnly = (f: Fixture) => f.expected_fault?.code === 'unsupported_construct'
  // A build refuses unread_param_foreign_index_set on the application it lifts.
  const refused = fixtures.filter(
    (f) => f.expected_fault && !buildOnly(f) && f.id !== 'unread_param_foreign_index_set',
  )
  it.each(refused)('$id is refused', (f) => {
    expect(refusalCode(read(f.path, tier))).toBe(f.expected_fault!.code)
  })

  // Two initial conditions over different cells of one state are not supported here.
  const legal = fixtures.filter(
    (f) => (!f.expected_fault || buildOnly(f)) && f.id !== 'initial_condition_some_cells',
  )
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

describe('two explicit initial conditions of one unknown (esm-spec §11.4.3)', () => {
  const shared = (name: string) =>
    flatten(
      loadString(readFileSync(fixturesDir('conformance', 'ic_system', 'fixtures', name), 'utf-8')),
    )

  it('keeps both when they set separate cells', () => {
    expect(shared('disjoint_rectangles.esm').fieldIcs).toHaveLength(2)
    expect(shared('disjoint_faq.esm').fieldIcs).toHaveLength(2)
  })

  it('refuses two that set the same cell', () => {
    expect(() => shared('overlapping_rectangles.esm')).toThrow(ConflictingDerivativeError)
    expect(() => shared('overlapping_faq.esm')).toThrow(ConflictingDerivativeError)
  })

  const over = (range: unknown) => ({
    op: 'faq',
    args: [],
    output_idx: ['i'],
    ranges: { i: range },
    expr: 'i',
  })
  it.each([
    [[1, 2, 3], [2, 2, 4], false],
    [[1, 2, 3], [3, 4], true],
    [[4, -1, 1], [2, 2], true],
    [[1, 1], [2, 3], false],
    [[2, 1], [1, 4], false],
    [{ from: 'rows' }, [2, 2], true],
  ])('compares the values of %j and %j', (a, b, meet) => {
    for (const [first, second] of [
      [a, b],
      [b, a],
    ]) {
      const coverage = new InitialCoverage()
      expect(coverage.add(over(first) as never)).toBe(false)
      expect(coverage.add(over(second) as never)).toBe(meet)
    }
  })

  it('indexes a large grid initialized one cell at a time', () => {
    const coverage = new InitialCoverage()
    for (let i = 1; i <= 20_000; i++) {
      if (coverage.add(over([i, i]) as never)) throw new Error(`unexpected overlap at ${i}`)
    }
    expect(coverage.add(over([20_000, 20_000]) as never)).toBe(true)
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

it('reports a joined array larger than its target during both validation and flattening', () => {
  const file = loadString(
    read('fixtures/whole_rhs_scalar_operand_extents.esm', 'broadcast_alignment'),
  )
  expect(validate(file).structural_errors).toContainEqual(
    expect.objectContaining({ code: 'array_shape_mismatch' }),
  )
  expect(() => flatten(file)).toThrow(expect.objectContaining({ code: 'array_shape_mismatch' }))
})
