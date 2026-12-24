/**
 * `faq_bare_array_operand` (esm-spec §4.3.1): a template application is
 * opaque, a derivative left-hand side exempts nothing, and the check reaches
 * inline subsystems.
 */
import { describe, it, expect } from 'vitest'
import { readFileSync } from 'fs'
import { dirname, join } from 'path'
import {
  loadPath,
  loadString,
  resolveSubsystemRefs,
  validate,
  validateText,
  ERROR_CODES,
} from './index.js'
import type { Expression, Model } from './types.js'
import { fixturesDir } from './test-helpers.js'

const faqDir = join(fixturesDir(), 'invalid', 'faq')

function faqBareDoc(expr: unknown): string {
  return JSON.stringify({
    esm: '1.2.0',
    metadata: { name: 't', authors: ['t'] },
    index_sets: { a_rows: { kind: 'interval', size: 2 } },
    models: {
      Probe: {
        variables: {
          v: { type: 'parameter', units: '1', shape: ['a_rows'], default: [1.0, 2.0] },
          w: { type: 'parameter', units: '1', shape: ['a_rows'], default: [10.0, 20.0] },
          out: { type: 'unknown', units: '1', shape: ['a_rows'] },
        },
        operators: { twice: { params: ['x'], body: { op: '*', args: [2.0, 'x'] } } },
        equations: [
          {
            lhs: 'out',
            rhs: {
              op: 'faq',
              args: [],
              semiring: 'sum_product',
              output_idx: ['i'],
              ranges: { i: { from: 'a_rows' } },
              expr,
            },
          },
        ],
      },
    },
  })
}

const findings = (text: string) =>
  validateText(text).structural_errors.filter((e) => e.code === ERROR_CODES.FAQ_BARE_ARRAY_OPERAND)

const apply = {
  op: 'apply_operator',
  args: [],
  name: 'twice',
  bindings: { x: 'v' },
}

describe('faq_bare_array_operand', () => {
  it('treats a template application as opaque', () => {
    expect(
      findings(faqBareDoc({ op: '+', args: [apply, { op: 'index', args: ['w', 'i'] }] })),
    ).toEqual([])
  })

  const perCell = join(
    fixturesDir(),
    'conformance/flatten/fixtures/definition_name_in_two_roles_per_cell.esm',
  )

  it('treats an application as opaque in a document already loaded', async () => {
    const file = await loadPath(perCell)
    expect(validate(file).structural_errors).toEqual([])
    await resolveSubsystemRefs(file, dirname(perCell))
    expect(validate(file).structural_errors).toEqual([])
  })

  it('treats an application in a mounted component as opaque', async () => {
    const host = JSON.stringify({
      esm: '2.7.0',
      metadata: { name: 'host' },
      models: { Host: { variables: {}, equations: [], subsystems: { M: { ref: perCell } } } },
    })
    expect(findings(host)).toEqual([])
    expect(
      validateText(host, { basePath: dirname(perCell) }).structural_errors.map((e) => e.code),
    ).toEqual([])
    const file = loadString(host)
    await resolveSubsystemRefs(file, dirname(perCell))
    expect(validate(file).structural_errors).toEqual([])
  })

  it('reports a bare read written into a loaded document in place of an application', async () => {
    const file = await loadPath(perCell)
    const model = file.models!.M as Model
    const rhs = { op: 'faq', args: [], output_idx: [], ranges: { k: { from: 'lev' } }, expr: 'x' }
    model.equations![2]!.rhs = rhs as unknown as Expression
    expect(validate(file).structural_errors.map((e) => e.code)).toEqual(['faq_bare_array_operand'])
  })

  it('still reports a bare read beside a template application, and only that one', () => {
    const got = findings(faqBareDoc({ op: '+', args: [apply, 'w'] }))
    expect(got.map((e) => (e.details as { variable: string }).variable)).toEqual(['w'])
  })

  it.each([
    [
      'bare_array_operand_derivative.esm',
      ['/models/Probe/equations/0/rhs', '/models/Probe/equations/1/rhs'],
    ],
    ['bare_array_operand_subsystem.esm', ['/models/Host/subsystems/Probe/equations/2/rhs']],
    ['bare_array_operand_beside_template.esm', ['/models/Probe/equations/0/rhs']],
  ])('reports %s at %j', (name, paths) => {
    const got = findings(readFileSync(join(faqDir, name), 'utf-8'))
    expect(got.map((e) => e.path)).toEqual(paths)
  })
})
