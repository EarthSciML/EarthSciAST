/**
 * What a save writes for a document edited after its load: the calls of what was
 * not edited, and every edit. Unedited documents are covered by the shared
 * fixtures of tests/conformance/round_trip and tests/conformance/flatten_wire.
 */
import { describe, expect, it } from 'vitest'
import { addCoupling } from './edit.js'
import { loadDocument, validateSchema } from './parse.js'
import { toJson } from './serialize.js'
import type { CouplingVariableMap, EsmFile, Equation, ExpressionNode, Model } from './types.js'

const call = (name: string, a: unknown) => ({
  op: 'apply_operator',
  args: [],
  name,
  bindings: { a },
})
const operators = {
  half: { defines: 'half', params: ['a'], body: { op: '*', args: [0.5, 'a'] } },
  ident: { defines: 'ident', params: ['a'], body: 'a' },
  // `a` as a range bound and as a `reshape` extent, where no call may stand.
  sized: {
    defines: 'sized',
    params: ['a'],
    body: {
      op: '*',
      args: [2, { op: 'faq', args: [], output_idx: [], ranges: { i: [1, 'a'] }, expr: 'i' }],
    },
  },
  reshaped: {
    defines: 'reshaped',
    params: ['a'],
    body: {
      op: '*',
      args: [2, { op: 'reshape', args: ['k'], shape: ['a'] }],
    },
  },
  twice: { defines: 'twice', params: ['a'], body: { op: '+', args: ['a', 'a'] } },
}
const sum = (...args: unknown[]) => ({ op: '+', args })
const product = (...args: unknown[]) => ({ op: '*', args })

/** `expression`, over `k`, as a coupling transform reads it: over `N.o`. */
const scoped = (expression: unknown) =>
  JSON.parse(JSON.stringify(expression).replaceAll('"k"', '"N.o"'))

function documentWith(rhs: unknown, transform?: unknown): EsmFile {
  const coupling = [
    { type: 'variable_map', from: 'N.o', to: 'M.k', transform: scoped(transform ?? null) },
  ]
  return loadDocument({
    esm: '2.7.0',
    metadata: { name: 'edited' },
    models: {
      M: {
        variables: { y: { type: 'unknown' }, k: { type: 'parameter', default: 2 } },
        operators,
        equations: [{ lhs: 'y', rhs }],
      },
      N: { variables: { o: { type: 'unknown' } }, equations: [{ lhs: 'o', rhs: 1 }] },
    },
    ...(transform === undefined ? {} : { coupling }),
  })
}
const equation = (file: EsmFile) => (file.models!.M as Model).equations[0] as Equation
const transformOf = (file: EsmFile) => (file.coupling![0] as CouplingVariableMap).transform
const saved = (file: EsmFile) => {
  const doc = JSON.parse(toJson(file))
  return {
    rhs: doc.models.M.equations[0].rhs,
    transform: doc.coupling?.[0].transform,
    operators: doc.models.M.operators,
  }
}

describe('saving an edited document', () => {
  const parts = sum(call('half', 'k'), call('half', call('ident', 'k')), call('ident', 'k'))

  it('keeps the calls beside and inside an edited expansion', () => {
    const file = documentWith(parts, parts)
    for (const node of [equation(file).rhs, transformOf(file)]) {
      const { args } = node as { args: ExpressionNode[] }
      args[1]!.args = [0.25, ...args[1]!.args!.slice(1)]
    }
    const want = sum(call('half', 'k'), product(0.25, call('ident', 'k')), call('ident', 'k'))
    expect(saved(file)).toEqual({ rhs: want, transform: scoped(want), operators })
  })

  it('keeps calls through edits that rebuild the document', () => {
    const file = documentWith(parts)
    const model = file.models!.M as Model
    const { args } = equation(file).rhs as { args: unknown[] }
    const rhs = sum(args[0], 'k') as unknown as Equation['rhs']
    const edited = {
      ...file,
      models: { ...file.models, M: { ...model, equations: [{ ...model.equations[0]!, rhs }] } },
    } as EsmFile
    expect(saved(edited).rhs).toEqual(sum(call('half', 'k'), 'k'))
    expect(saved(edited).operators).toEqual({ half: operators.half })
    const coupled = addCoupling(file, { type: 'operator_compose', systems: ['M', 'N'] })
    expect(saved(coupled).operators).toEqual(operators)
  })

  it('writes an expansion as it stands once its definition changed', () => {
    const file = documentWith(call('half', 'k'))
    const block = file.componentTemplates!['models.M'] as typeof operators
    block.half.body.args[0] = 0.75
    expect(saved(file).rhs).toEqual(product(0.5, 'k'))
  })

  it('checks equations and transforms against explicit component overrides', () => {
    const half = { ...operators.half, body: product(0.75, 'a') }
    const ref = call('half', 'k')
    const file = documentWith(ref, ref)
    Object.assign(file.models!.M!, { operators: { half } })
    expect(saved(file)).toEqual({
      rhs: product(0.5, 'k'),
      transform: product(0.5, 'N.o'),
      operators: { ...operators, half },
    })
  })

  it('restores calls in subsystems alongside a child named op', () => {
    const child = {
      variables: { y: { type: 'unknown' } },
      equations: [{ lhs: 'y', rhs: call('half', 2) }],
    }
    const file = loadDocument({
      esm: '2.7.0',
      metadata: { name: 'mounted' },
      models: {
        M: { variables: {}, equations: [], operators, subsystems: { op: child, Sink: child } },
      },
    })
    const children = JSON.parse(toJson(file)).models.M.subsystems
    for (const name of ['op', 'Sink']) expect(children[name].equations).toEqual(child.equations)
  })

  it.each([
    { name: 'sized', size: call('ident', 3), fields: { ranges: { i: [1, 3] } } },
    { name: 'sized', size: call('twice', 3), fields: { ranges: { i: [1, sum(3, 3)] } } },
    { name: 'reshaped', size: call('ident', 3), fields: { shape: [3] } },
  ] as const)('writes no call in structural fields of $name', ({ name, size, fields }) => {
    const file = documentWith(call(name, size))
    ;(equation(file).rhs as ExpressionNode).args![0] = 4
    const operand = operators[name].body.args[1] as ExpressionNode
    expect(saved(file).rhs).toEqual(product(4, { ...operand, ...fields }))
    expect(validateSchema(JSON.parse(toJson(file)))).toEqual([])
  })

  it('rejects an expression substituted for a reshape dimension', () => {
    expect(() => documentWith(call('reshaped', call('twice', 3)))).toThrow(/reshape dimensions/)
  })

  it('saves deeply shared calls without walking their expansion', () => {
    let nested: unknown = 'k'
    for (let i = 0; i < 36; i++) nested = call('twice', nested)
    expect(saved(documentWith(sum(nested, 'k'), nested))).toMatchObject({
      rhs: sum(nested, 'k'),
      transform: scoped(nested),
    })
  })
})
