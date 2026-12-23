import { describe, expect, it } from 'vitest'
import { flatten, validate, type EsmFile } from './index.js'

/** `M` with subsystem `Sub`, beside a top-level reaction system `Chem`. */
const messages = (model: object, reactions: object[] = []): string[] =>
  validate({
    esm: '2.6.0',
    metadata: { name: 'qualified names' },
    models: {
      M: {
        variables: { x: { type: 'unknown', default: 1 }, k: { type: 'parameter', default: 1 } },
        equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 'k' }],
        subsystems: {
          Sub: { variables: { p: { type: 'parameter', default: 1 } }, equations: [] },
        },
        ...model,
      },
    },
    reaction_systems: {
      Chem: {
        species: { A: { default: 1 } },
        parameters: { r: { default: 1 } },
        reactions: [
          {
            id: 'R1',
            substrates: [{ species: 'A', stoichiometry: 1 }],
            products: null,
            rate: 'r',
          },
          ...reactions,
        ],
      },
    },
  }).structural_errors.map((e) => `${e.code}: ${e.message}`)

const event = (lhs: string): object => ({
  continuous_events: [{ conditions: ['x'], affects: [{ lhs, rhs: 0 }] }],
})

describe('dotted references in messages (CONFORMANCE_SPEC §7.2)', () => {
  it.each([
    // Read from the top of the document, resolved or not: already full.
    ['Chem.A', '"Chem.A"'],
    ['Chem.missing', '"Chem.missing"'],
    ['Nope.x', '"Nope.x"'],
    ['M.x', '"M.x"'],
    // A local subsystem head, resolved or not, and a bare name: prefixed.
    ['Sub.p', '"M.Sub.p"'],
    ['Sub.missing', '"M.Sub.missing"'],
    ['nope', '"M.nope"'],
  ])('event affect %s is named %s', (lhs, shown) => {
    expect(messages(event(lhs))).toEqual([
      `event_var_undeclared: Variable ${shown} in continuous event affects is not declared`,
    ])
  })

  it.each([
    ['Sub.p', "'M.Sub.p'"],
    ['M.Sub.p', "'M.Sub.p'"],
  ])('an equation defining parameter %s names %s', (lhs, shown) => {
    const found = messages({ equations: [{ lhs, rhs: 0 }] })
    expect(found.filter((m) => m.startsWith('equation_defines_parameter'))).toEqual([
      expect.stringContaining(`defines ${shown},`),
    ])
  })

  it.each([
    ['Other.missing', 'Other.missing'],
    ['Sub.missing', 'M.Sub.missing'],
    ['missing', 'M.missing'],
  ])('an undeclared bound %s is named %s by validate and flatten', (ub, shown) => {
    const file = {
      esm: '2.6.0',
      metadata: { name: 'bound' },
      models: {
        M: {
          variables: { x: { type: 'unknown', default: 1, ub } },
          equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 0 }],
          subsystems: { Sub: { variables: {}, equations: [] } },
        },
      },
    }
    expect(validate(file).structural_errors.map((e) => e.message)).toEqual([
      `Variable "${shown}" referenced as the ub of 'M.x' but not declared`,
    ])
    expect(() => flatten(file as unknown as EsmFile)).toThrow(`: '${shown}' does not resolve`)
  })

  it('a reactant of another system is named by its full path', () => {
    const reaction = (species: string): object => ({
      id: 'R2',
      substrates: [{ species, stoichiometry: 1 }],
      products: null,
      rate: 'r',
    })
    expect(messages({}, [reaction('M.x'), reaction('B')])).toEqual([
      expect.stringContaining('"M.x"'),
      expect.stringContaining('"Chem.B"'),
    ])
  })
})
