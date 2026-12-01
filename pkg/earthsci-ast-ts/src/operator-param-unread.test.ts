/**
 * esm-spec §9.6.1: validation warns, on its non-unit `warnings` channel, about
 * an operator parameter its body never names (`operator_param_unread`).
 * Fixtures shared with the other four bindings
 * (`tests/conformance/operator_param_unread/`).
 */

import { readFileSync } from 'node:fs'
import path from 'node:path'
import { fileURLToPath } from 'node:url'
import { describe, expect, it } from 'vitest'
import { loadString } from './parse.js'
import { validate, validateText } from './validate.js'

const here = path.dirname(fileURLToPath(import.meta.url))
const dir = path.resolve(here, '../../../tests/conformance/operator_param_unread')
const expected = JSON.parse(readFileSync(path.join(dir, 'expected.json'), 'utf8')) as {
  warnings: Record<string, { code: string; path: string }[]>
}

const pairs = (ws: { code: string; path: string }[]): string[] =>
  ws.map((w) => `${w.code} ${w.path}`).sort()

describe('operator_param_unread (esm-spec §9.6.1)', () => {
  for (const [fixture, want] of Object.entries(expected.warnings)) {
    const text = readFileSync(path.join(dir, fixture), 'utf8')
    for (const [how, run] of [
      ['a loaded document', () => validate(loadString(text))],
      ['JSON text', () => validateText(text)],
    ] as const) {
      it(`${fixture}: warns on the non-unit channel (${how})`, () => {
        const result = run()
        expect(result.is_valid).toBe(true)
        expect(pairs(result.warnings)).toEqual(pairs(want))
        const codes = new Set(want.map((w) => w.code))
        expect(result.unit_warnings.filter((w) => codes.has(w.code))).toEqual([])
      })
    }
  }

  it('a definition that names every parameter draws no warning', () => {
    const doc = JSON.parse(readFileSync(path.join(dir, 'unread_param.esm'), 'utf8')) as {
      models: { M: { operators: Record<string, { body: unknown }> } }
    }
    const ops = doc.models.M.operators
    ops.double_b!.body = { op: '*', args: ['a', 'b'] }
    ops.drop_second!.body = { op: '+', args: ['p', 'r'] }
    const result = validate(loadString(JSON.stringify(doc)))
    expect(result.warnings.filter((w) => w.code === 'operator_param_unread')).toEqual([])
  })

  it('a parameter named after an Object.prototype member is still judged', () => {
    const doc = {
      esm: '2.6.0',
      metadata: { name: 'proto_param' },
      models: {
        M: {
          variables: { x: { type: 'parameter', default: 1.0 }, y: { type: 'unknown' } },
          equations: [
            {
              lhs: 'y',
              rhs: {
                op: 'apply_operator',
                args: [],
                name: 'keep_b',
                bindings: { constructor: 'x', b: 'x' },
              },
            },
          ],
          operators: {
            keep_b: { params: ['constructor', 'b'], body: { op: '*', args: [2, 'b'] } },
          },
        },
      },
    }
    const result = validate(loadString(JSON.stringify(doc)))
    expect(pairs(result.warnings.filter((w) => w.code === 'operator_param_unread'))).toEqual([
      'operator_param_unread /models/M/operators/keep_b/params/0',
    ])
  })
})
