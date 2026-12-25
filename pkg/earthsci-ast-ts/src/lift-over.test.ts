import { describe, expect, it } from 'vitest'
import { flatten } from './flatten.js'
import { loadDocument, loadPath, loadString } from './parse.js'
import { resolveSubsystemRefsSync } from './ref-loading.js'
import { toJson } from './serialize.js'
import { fixturesDir } from './test-helpers.js'
import type { EsmFile, ExpressionNode, Model } from './types.js'

const fixture = fixturesDir('conformance', 'lift_over')
const host = { esm: '2.4.0', metadata: { name: 'host' } }
const leaf = { esm: '2.4.0', metadata: { name: 'leaf' } }
const interval = (size: number | string) => ({ kind: 'interval', size })
const parameter = { type: 'parameter', units: '1' }
const unknown = { type: 'unknown', units: '1' }

function mount(document: object, leaves: Record<string, object>): EsmFile {
  const file = loadDocument(document)
  resolveSubsystemRefsSync(file, '.', (ref) => JSON.stringify(leaves[ref]))
  return file
}

function model(file: EsmFile, name: string): Model {
  return file.models?.[name] as Model
}

describe('mount-edge lift_over', () => {
  it('gathers an offset FAQ through an identity indexed definition', () => {
    const file = mount(
      {
        ...host,
        index_sets: { x: interval(2) },
        models: { Col: { ref: 'leaf.esm', lift_over: ['x'] } },
      },
      {
        'leaf.esm': {
          ...leaf,
          index_sets: { lev: interval(3) },
          models: {
            Column: {
              variables: { y: { ...unknown, shape: ['lev'] } },
              equations: [
                {
                  lhs: { op: 'index', args: ['y', 'l'] },
                  rhs: {
                    op: 'faq',
                    args: [],
                    output_idx: ['l'],
                    ranges: { l: { from: 'lev' } },
                    expr: {
                      op: 'faq',
                      args: [],
                      output_idx: ['k'],
                      ranges: { k: [2, 4] },
                      expr: 'k',
                    },
                  },
                },
              ],
            },
          },
        },
      },
    )
    const equation = model(file, 'Col').equations[0]
    expect(equation.lhs).toBe('y')
    expect(equation.rhs).toMatchObject({ expr: { op: '+', args: ['l', 1] } })
  })

  it('preserves a computed FAQ input and its own loop when lifting an indexed array', () => {
    const file = loadPath(`${fixture}/computed-host.esm`, { onUnitWarning: () => {} })
    resolveSubsystemRefsSync(file, fixture)
    const rhs = model(file, 'Col').equations[0].rhs as ExpressionNode
    const [x, level] = rhs.output_idx!
    expect(level).not.toBe('i')
    const input = {
      op: 'faq',
      args: ['u', 'scale'],
      output_idx: ['i'],
      ranges: { i: [0, 2] },
      expr: {
        op: '*',
        args: [
          { op: 'index', args: ['u', x, { op: '+', args: ['i', 1] }] },
          { op: 'index', args: ['scale', x] },
        ],
      },
    }
    expect(rhs.args).toEqual([input])
    expect(rhs.expr).toEqual({ op: 'index', args: [input, level] })
  })

  it('counts singleton output slots when lifting an indexed FAQ', () => {
    const input = {
      op: 'faq',
      args: [],
      output_idx: ['i', 1],
      ranges: { i: [1, 2] },
      expr: 'scale',
    }
    const file = mount(
      {
        ...host,
        index_sets: { x: interval(2) },
        models: { Col: { ref: 'leaf.esm', lift_over: ['x'] } },
      },
      {
        'leaf.esm': {
          ...leaf,
          models: {
            Column: {
              variables: { y: unknown, scale: parameter },
              equations: [{ lhs: 'y', rhs: { op: 'index', args: [input, 1, 1] } }],
            },
          },
        },
      },
    )
    const rhs = model(file, 'Col').equations[0].rhs as ExpressionNode
    const [x] = rhs.output_idx!
    expect(rhs.expr).toEqual({
      op: 'index',
      args: [{ ...input, args: ['scale'], expr: { op: 'index', args: ['scale', x] } }, 1, 1],
    })
  })

  it('rewrites the shared fixture through loading, flattening and emit', () => {
    const file = loadPath(`${fixture}/host.esm`, { onUnitWarning: () => {} })
    resolveSubsystemRefsSync(file, fixture)
    const col = model(file, 'Col')
    expect(col.variables.a.shape).toEqual(['x', 'y', 'lev'])
    expect(col.variables.s.shape).toEqual(['x', 'y'])
    expect((col.subsystems?.par as Model).variables.kfac.shape).toEqual(['x', 'y'])
    const rhs = (name: string) => col.equations.find((equation) => equation.lhs === name)?.rhs
    const index = (...args: unknown[]) => ({ op: 'index', args })
    expect(rhs('s2')).toMatchObject({
      op: 'faq',
      output_idx: ['_p0', '_p1'],
      expr: {
        op: 'faq',
        output_idx: [],
        ranges: { j: { from: 'lev' } },
        expr: index('a', '_p0', '_p1', 'j'),
      },
    })
    expect(rhs('e')).toMatchObject({
      op: 'faq',
      output_idx: ['_p0', '_p1', '_p2'],
      expr: { op: '*', args: [index('a', '_p0', '_p1', '_p2'), index('a', '_p0', '_p1', '_p2')] },
    })
    expect(rhs('r')).toMatchObject({
      output_idx: ['_p0', '_p1', 'k'],
      ranges: { _p0: { from: 'x' }, _p1: { from: 'y' } },
    })
    expect(JSON.stringify(rhs('r'))).toContain('"args":["r","_p0","_p1",')
    expect(rhs('m')).toMatchObject({
      op: 'makearray',
      regions: [
        [
          [1, 2],
          [1, 2],
          [1, 1],
        ],
        [
          [1, 2],
          [1, 2],
          [2, 3],
        ],
        [
          [1, 2],
          [1, 2],
          [2, 1],
        ],
      ],
      values: [
        { op: 'faq', expr: { op: 'faq', expr: index('a', '_p0', '_p1', 'kk') } },
        { op: 'faq', output_idx: ['_p0', '_p1', 'kn'] },
        0,
      ],
    })
    expect(JSON.stringify(rhs('g'))).toContain('"op":"ifelse"')
    expect(JSON.stringify(rhs('g'))).toContain('"args":["_p2",-1]')
    const system = flatten(file)
    expect(system.stateVariables['Col.y']?.shape).toEqual(['x', 'y', 'lev'])
    expect(system.stateVariables['Col.z']?.shape).toEqual(['x', 'y'])
    expect(system.parameters['Col.a']).toBeUndefined()
    expect(JSON.stringify(system.equations)).toContain('"args":["Host.F","_p0","_p1"')
    const emitted = toJson(file)
    expect(emitted).not.toContain('"lift_over"')
    expect(emitted).not.toContain('"apply_operator"')
    expect(toJson(loadString(emitted))).toBe(emitted)
  })

  it('keeps the result index outside a nested reduction that shadows its name', () => {
    const file = mount(
      {
        ...host,
        index_sets: { x: interval(2) },
        models: { Col: { ref: 'leaf.esm', lift_over: ['x'] } },
      },
      {
        'leaf.esm': {
          ...leaf,
          index_sets: { lev: interval(2) },
          models: {
            Column: {
              variables: { y: { ...unknown, shape: ['lev'], default: 0 } },
              equations: [
                {
                  lhs: { op: 'D', args: ['y'], wrt: 't' },
                  rhs: {
                    op: 'faq',
                    args: [],
                    output_idx: ['j'],
                    ranges: { j: { from: 'lev' } },
                    expr: {
                      op: 'faq',
                      args: [],
                      output_idx: ['k'],
                      ranges: { k: { from: 'lev' } },
                      expr: {
                        op: 'faq',
                        args: [],
                        output_idx: [],
                        reduce: '+',
                        ranges: { j: [1, 2] },
                        expr: { op: '+', args: ['k', 'j'] },
                      },
                    },
                  },
                },
              ],
            },
          },
        },
      },
    )
    const equation = model(file, 'Col').equations[0]
    const rhs = equation.rhs as ExpressionNode
    const [x, level] = rhs.output_idx ?? []
    expect(rhs.ranges?.[level]).toEqual({ from: 'lev' })
    expect(level).not.toBe('j')
    expect(rhs.expr).toMatchObject({
      op: 'faq',
      output_idx: [],
      reduce: '+',
      ranges: { j: [1, 2] },
      expr: { op: '+', args: [level, 'j'] },
    })
    expect(equation.lhs).toMatchObject({
      output_idx: [x, level],
      expr: { op: 'D', args: [{ op: 'index', args: ['y', x, level] }] },
    })
  })

  it('lifts a subsystem after renaming while replicating defaults and inferring shapes', () => {
    const file = mount(
      {
        ...host,
        metaparameters: { NX: { type: 'integer', default: 2 } },
        index_sets: { x: interval('NX'), y: interval(1) },
        models: {
          Parent: {
            variables: {},
            equations: [],
            subsystems: {
              Child: { ref: 'leaf.esm', index_set_rename: { x: 'lev' }, lift_over: ['y', 'x'] },
            },
          },
        },
      },
      {
        'leaf.esm': {
          ...leaf,
          index_sets: { x: interval(3) },
          models: {
            Leaf: {
              variables: {
                a: { ...parameter, shape: ['x'], default: [1, 2, 3] },
                b: { ...parameter, default: 4 },
                c: unknown,
              },
              equations: [{ lhs: 'c', rhs: { op: '+', args: ['a', 'b'] } }],
            },
          },
        },
      },
    )
    const child = model(file, 'Parent').subsystems?.Child as Model
    expect(child.variables.a).toMatchObject({
      shape: ['y', 'x', 'lev'],
      default: [
        [
          [1, 2, 3],
          [1, 2, 3],
        ],
      ],
    })
    expect(child.variables.b).toMatchObject({ shape: ['y', 'x'], default: 4 })
    expect(child.variables.c.shape).toEqual(['y', 'x', 'lev'])
    expect(child.equations[0].rhs).toMatchObject({
      ranges: { _p0: { from: 'y' }, _p1: { from: 'x' }, _p2: { from: 'lev' } },
      expr: {
        args: [
          { op: 'index', args: ['a', '_p0', '_p1', '_p2'] },
          { op: 'index', args: ['b', '_p0', '_p1'] },
        ],
      },
    })
  })

  it('uses the immediate mounting document axes for a nested edge', () => {
    const file = mount(
      {
        ...host,
        models: { Mounted: { ref: 'assembly.esm' } },
      },
      {
        'assembly.esm': {
          ...leaf,
          metaparameters: { N: { type: 'integer', default: 2 } },
          index_sets: { x: interval('N') },
          models: { Column: { ref: 'leaf.esm', lift_over: ['x'] } },
        },
        'leaf.esm': {
          ...leaf,
          index_sets: { lev: interval(2) },
          models: {
            Column: {
              variables: { a: { ...parameter, shape: ['lev'], default: [1, 2] } },
              equations: [],
            },
          },
        },
      },
    )
    expect(model(file, 'Mounted').variables.a).toMatchObject({
      shape: ['x', 'lev'],
      default: [
        [1, 2],
        [1, 2],
      ],
    })
  })

  it.each([true, false])('does not get lift axes from a sibling mount', (siblingFirst) => {
    const sibling = { ref: 'mesh.esm' }
    const column = { ref: 'leaf.esm', lift_over: ['x'] }
    const models = siblingFirst
      ? { Sibling: sibling, Column: column }
      : { Column: column, Sibling: sibling }
    expect(() =>
      mount(
        {
          ...host,
          models: { Mounted: { ref: 'assembly.esm', model: 'Column' } },
        },
        {
          'assembly.esm': { ...leaf, models },
          'mesh.esm': {
            ...leaf,
            index_sets: { x: interval(2) },
            models: { Mesh: { variables: {}, equations: [] } },
          },
          'leaf.esm': {
            ...leaf,
            models: { Column: { variables: { a: { ...parameter, default: 1 } }, equations: [] } },
          },
        },
      ),
    ).toThrow(expect.objectContaining({ code: 'undefined_index_set' }))
  })

  it.each([[], ['x', 'x'], [''], ['x', 2], null, 'x'].map((lift_over) => ({ lift_over })))(
    'reports lift_over_invalid for malformed axes %j',
    ({ lift_over }) => {
      expect(() =>
        loadDocument({ ...host, models: { Col: { ref: 'leaf.esm', lift_over } } }),
      ).toThrow(expect.objectContaining({ code: 'lift_over_invalid' }))
    },
  )

  it('rejects axes of the mounted component and undeclared host axes', () => {
    const leaves = {
      'leaf.esm': {
        ...leaf,
        index_sets: { lev: interval(2) },
        models: { Leaf: { variables: { a: { ...parameter, shape: ['lev'] } }, equations: [] } },
      },
    }
    const makeHost = (axis: string) => ({
      ...host,
      index_sets: { x: interval(2) },
      models: { Col: { ref: 'leaf.esm', lift_over: [axis] } },
    })
    expect(() => mount(makeHost('lev'), leaves)).toThrow(
      expect.objectContaining({ code: 'lift_over_invalid' }),
    )
    expect(() => mount(makeHost('y'), leaves)).toThrow(
      expect.objectContaining({ code: 'undefined_index_set' }),
    )
  })

  it.each([
    { discrete_events: [] },
    { equations: [{ lhs: 'b', rhs: { op: 'transpose', args: ['a'], perm: [1] } }] },
    {
      equations: [
        {
          lhs: 'b',
          rhs: {
            op: '+',
            args: [
              1,
              {
                op: 'makearray',
                args: [],
                regions: [
                  [
                    [1, 1],
                    [1, 1],
                  ],
                ],
                values: [2],
              },
            ],
          },
        },
      ],
    },
  ])('refuses unsupported lifted constructs', (fields) => {
    expect(() =>
      mount(
        {
          ...host,
          index_sets: { x: interval(2) },
          models: { Col: { ref: 'leaf.esm', lift_over: ['x'] } },
        },
        {
          'leaf.esm': {
            ...leaf,
            index_sets: { lev: interval(2) },
            models: {
              Column: {
                variables: {
                  a: { ...parameter, shape: ['lev'] },
                  b: { ...unknown, shape: ['lev'] },
                },
                equations: [],
                ...fields,
              },
            },
          },
        },
      ),
    ).toThrow(expect.objectContaining({ code: 'lift_over_unsupported' }))
  })

  // esm-spec §4.3.2: a `makearray` region value of lower rank than its region
  // covers the region's non-singleton axes; one with a literal output index
  // counts it. Lifted, every region value is read at the cell on every axis:
  // one named output loop for the lifted axis and one per axis of the variable.
  for (const columns of [1, 3]) {
    it(`lifts region values of both §4.3.2 forms over ${columns} column(s)`, () => {
      const file = loadPath(`${fixture}/region-forms-host-${columns}.esm`, {
        onUnitWarning: () => {},
      })
      resolveSubsystemRefsSync(file, fixture)
      const equations = model(file, 'Col').equations
      for (const name of ['m', 'f', 'c']) {
        const rhs = equations.find((e) => e.lhs === name)!.rhs as ExpressionNode
        expect(rhs.op).toBe('makearray')
        for (const [i, value] of (rhs.values as ExpressionNode[]).entries()) {
          const outputs = value.output_idx as unknown[]
          expect(outputs).toHaveLength(3)
          expect(outputs.every((o) => typeof o === 'string')).toBe(true)
          expect((rhs.regions as unknown[][])[i][0]).toEqual([1, columns])
        }
        const [first, second] = rhs.values as ExpressionNode[]
        if (name === 'm') {
          expect(first.output_idx![2]).toBe(second.output_idx![2])
        }
        if (name === 'f') {
          expect(first.output_idx!.map((loop) => first.ranges![String(loop)])).toEqual([
            { from: 'x' },
            [1, 1],
            { from: 'sp' },
          ])
        }
      }
    })
  }

  it('preserves literal slots and gathers a nested single-species region at its offset', () => {
    const file = loadPath(`${fixture}/region-forms-single-species-host.esm`, {
      onUnitWarning: () => {},
    })
    resolveSubsystemRefsSync(file, fixture)
    const equations = model(file, 'Col').equations
    const f = equations.find((e) => e.lhs === 'f')!.rhs as ExpressionNode
    const [face] = f.values as ExpressionNode[]
    expect(face.output_idx!.map((loop) => face.ranges![String(loop)])).toEqual([
      { from: 'x' },
      [1, 1],
      { from: 'sp' },
    ])

    const g = equations.find((e) => e.lhs === 'g')!.rhs as ExpressionNode
    const [column, level, species] = g.output_idx!
    const [, regions] = (g.expr as ExpressionNode).args as [number, ExpressionNode]
    const [, interior, boundary] = regions.args as ExpressionNode[]
    expect(interior).toEqual({
      op: 'index',
      args: ['a', column, { op: 'max', args: [1, { op: '+', args: [level, -1] }] }, 1],
    })
    expect(boundary).toMatchObject({
      op: 'ifelse',
      args: [
        expect.anything(),
        { op: '*', args: [3, { op: 'index', args: ['a', column, 1, species] }] },
        0,
      ],
    })
  })

  for (const [name, reason] of [
    ['higher-rank', 'rank 3 fills a region of rank 2'],
    ['count-mismatch', '2 non-singleton axes'],
  ]) {
    it(`refuses a region value that does not fit (${name})`, () => {
      const file = loadPath(`${fixture}/region-forms-refused-${name}-host.esm`, {
        onUnitWarning: () => {},
      })
      expect(() => resolveSubsystemRefsSync(file, fixture)).toThrow(
        expect.objectContaining({
          code: 'lift_over_unsupported',
          message: expect.stringContaining(reason),
        }),
      )
    })
  }

  // esm-spec §4.7 item 2: `index(E, s…)` at a lifted cell is `E` with that
  // cell's inputs, indexed on `E`'s own axes. An index into a makearray of
  // scalar values keeps the makearray, its regions unchanged, each value read
  // at the cell; a whole array read as an operand is read over its own axes.
  for (const columns of [1, 3]) {
    it(`reads an index into an expression at the cell over ${columns} column(s)`, () => {
      const file = loadPath(`${fixture}/index-forms-host-${columns}.esm`, {
        onUnitWarning: () => {},
      })
      resolveSubsystemRefsSync(file, fixture)
      const equations = model(file, 'Col').equations
      const rhs = (name: string) => equations.find((e) => e.lhs === name)!.rhs as ExpressionNode
      const p = rhs('p')
      expect(p.output_idx).toHaveLength(3)
      const read = p.expr as ExpressionNode
      expect(read.op).toBe('index')
      const [base, subscript] = read.args as [ExpressionNode, unknown]
      expect(base.op).toBe('makearray')
      expect(base.regions).toEqual([[[1, 1]], [[2, 2]]])
      expect(subscript).toBe('s')
      const [x] = p.output_idx as string[]
      expect(JSON.stringify(base.values)).toContain(`"args":["a","${x}","k",1]`)
      // An elementwise operation over arrays of the subscripts' rank: the index read
      // operand by operand, `index(a*a+1, k, s)` as `index(a, x, k, s)*index(a, x, k, s)+1`.
      const e = rhs('e').expr as ExpressionNode
      expect(e.op).toBe('+')
      expect(JSON.stringify(e)).toContain(`{"op":"index","args":["a","${x}","k","s"]}`)
      expect(JSON.stringify(e)).not.toContain('"op":"faq"')
    })
  }

  // An elementwise operation is read operand by operand only where that keeps
  // its meaning: one subscript back (`index(a + 1, k - 1)`) reads the computed
  // array's zero ghost at `k = 1` (esm-spec §4.3.3), so the base stays an
  // array read at the cell.
  it('does not take apart an index off its axes', () => {
    const file = loadPath(`${fixture}/index-shift-host.esm`, { onUnitWarning: () => {} })
    resolveSubsystemRefsSync(file, fixture)
    const rhs = model(file, 'Col').equations[0].rhs as ExpressionNode
    const read = rhs.expr as ExpressionNode
    expect(read.op).toBe('index')
    expect((read.args[0] as ExpressionNode).op).toBe('+')
  })

  it.each([
    { range: [0, 2], op: 'index' },
    { range: [1, 2, 5], op: 'index' },
    { range: [1, 1, 3], op: '+' },
    { range: [3, -1, 1], op: '+' },
  ])('uses inline range $range to prove gather bounds', ({ range, op }) => {
    const file = mount(
      {
        ...host,
        index_sets: { x: interval(1) },
        models: { Col: { ref: 'leaf.esm', lift_over: ['x'] } },
      },
      {
        'leaf.esm': {
          ...leaf,
          index_sets: { lev: interval(3) },
          models: {
            Col: {
              variables: {
                a: { ...parameter, shape: ['lev'], default: [2, 4, 8] },
                y: { ...unknown, shape: ['lev'] },
              },
              equations: [
                {
                  lhs: 'y',
                  rhs: {
                    op: 'faq',
                    args: ['a'],
                    output_idx: ['k'],
                    ranges: { k: range },
                    expr: { op: 'index', args: [{ op: '+', args: ['a', 1] }, 'k'] },
                  },
                },
              ],
            },
          },
        },
      },
    )
    const rhs = model(file, 'Col').equations[0].rhs as ExpressionNode
    expect((rhs.expr as ExpressionNode).op).toBe(op)
  })

  it('still refuses a nested makearray whose rank is not the result rank', () => {
    const file = loadPath(`${fixture}/index-forms-refused-nested-rank-host.esm`, {
      onUnitWarning: () => {},
    })
    expect(() => resolveSubsystemRefsSync(file, fixture)).toThrow(
      expect.objectContaining({ code: 'lift_over_unsupported' }),
    )
  })

  it.each([
    'per-cell-only',
    'reactions',
    'const',
    'siblings',
    'siblings-refused-axes',
    'siblings-bare-array',
    'siblings-nested',
    'siblings-subsystem',
  ])('refuses %s, which the lifted equations cannot express', (name) => {
    const file = loadPath(`${fixture}/${name}-host.esm`, { onUnitWarning: () => {} })
    expect(() => resolveSubsystemRefsSync(file, fixture)).toThrow(
      expect.objectContaining({ code: 'lift_over_unsupported' }),
    )
  })

  it.each([false, true])(
    'refuses a bare array in a mounted sibling subsystem (outer mount %s)',
    (outer) => {
      const assembly = {
        ...host,
        index_sets: { x: interval(2), lev: interval(3) },
        models: {
          Reader: { ref: 'reader.esm', lift_over: ['x'] },
          Shared: { variables: {}, equations: [], subsystems: { column: { ref: 'column.esm' } } },
        },
      }
      const leaves = {
        'assembly.esm': assembly,
        'reader.esm': {
          ...leaf,
          models: {
            Reader: {
              variables: { y: { ...unknown, default: 0 } },
              equations: [{ lhs: { op: 'D', args: ['y'], wrt: 't' }, rhs: 'Shared.column.prof' }],
            },
          },
        },
        'column.esm': {
          ...leaf,
          index_sets: { lev: interval(3) },
          models: {
            Col: {
              variables: { prof: { ...parameter, shape: ['lev'], default: [1, 2, 3] } },
              equations: [],
            },
          },
        },
      }
      const root = outer
        ? { ...host, models: { Reader: { ref: 'assembly.esm', model: 'Reader' } } }
        : assembly
      expect(() => mount(root, leaves)).toThrow(
        expect.objectContaining({
          code: 'lift_over_unsupported',
          message: expect.stringContaining('Shared.column.prof'),
        }),
      )
    },
  )

  it('reads a sibling that is not lifted on its own shape', () => {
    const file = loadPath(`${fixture}/siblings-unlifted-host.esm`, { onUnitWarning: () => {} })
    resolveSubsystemRefsSync(file, fixture)
    const r = model(file, 'Reader').equations[0].rhs as ExpressionNode
    const [x] = r.output_idx as string[]
    expect(r.expr).toEqual({
      op: '+',
      args: [
        {
          op: '*',
          args: [
            { op: 'index', args: ['a', x, 'k'] },
            { op: 'index', args: ['Shared.prof', 'k'] },
          ],
        },
        'Shared.c',
      ],
    })
  })
})

it('allows a dotted location on a lifted sibling', () => {
  loadPath(`${fixture}/siblings-location-host.esm`, { onUnitWarning: () => {} })
})
