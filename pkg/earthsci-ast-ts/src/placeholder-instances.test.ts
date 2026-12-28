/**
 * The intermediate equations of an operator model (esm-spec §6.4): what `_var`
 * stands for, and where the instances of an intermediate can be read.
 */

import { readFileSync } from 'fs'
import { dirname, join } from 'path'
import { fileURLToPath } from 'url'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { flatten, loadString } from './index'

const fixtures = join(
  dirname(fileURLToPath(import.meta.url)),
  '../../../tests/conformance/placeholder_instances/fixtures',
)

beforeEach(() => {
  vi.spyOn(console, 'warn').mockImplementation(() => {})
})
afterEach(() => {
  vi.restoreAllMocks()
})

const D = (name: string) => ({ op: 'D', args: [name], wrt: 't' })
const overCells = (body: unknown) => ({
  op: 'faq',
  args: [],
  expr: body,
  output_idx: ['i'],
  ranges: { i: [1, 2] },
})

describe('`_var` stands for the ODE states of the target only (esm-spec §6.4)', () => {
  function document(extra: { variable: Record<string, unknown>; equation: unknown }) {
    return loadString(
      JSON.stringify({
        esm: '2.7.0',
        metadata: { name: 'ode_states_only' },
        index_sets: { x: { kind: 'interval', size: 2 } },
        models: {
          Chem: {
            variables: { a: { type: 'unknown', default: 1 }, ...extra.variable },
            equations: [{ lhs: D('a'), rhs: { op: '-', args: ['a'] } }, extra.equation],
          },
          Adv: {
            variables: { u: { type: 'parameter', default: 0.5 } },
            equations: [{ lhs: D('_var'), rhs: { op: '*', args: ['u', '_var'] } }],
          },
        },
        coupling: [{ type: 'operator_compose', systems: ['Chem', 'Adv'] }],
      }),
    )
  }

  // It used to stand for `Chem.h` too: the operator then wrote a second
  // equation for it, refused with `equation_count_mismatch`.
  it('not for an algebraic unknown', () => {
    const flat = flatten(
      document({
        variable: { h: { type: 'unknown', default: 1 } },
        equation: { lhs: 0, rhs: { op: '-', args: ['h', 'a'] } },
      }),
    )
    expect(flat.equations).toHaveLength(2)
    expect(Object.keys(flat.algebraicVariables)).toEqual(['Chem.h'])
  })

  // It used to stand for `Chem.m` too, which is in `stateVariables` as well:
  // `m[i] = i a` silently became `D(m) = i a + u m`.
  it('not for an arrayed observed', () => {
    const flat = flatten(
      document({
        variable: { m: { type: 'unknown', shape: ['x'] } },
        equation: {
          lhs: overCells({ op: 'index', args: ['m', 'i'] }),
          rhs: overCells({ op: '*', args: ['i', 'a'] }),
        },
      }),
    )
    expect(flat.equations).toHaveLength(2)
    expect(Object.keys(flat.observedVariables)).toEqual(['Chem.m'])
    expect(flat.equations[1]!.lhs).toEqual(overCells({ op: 'index', args: ['Chem.m', 'i'] }))
  })
})

describe('where an instance can be read (esm-spec §6.4, points 5 and 7)', () => {
  // Fixtures are edited as plain JSON.
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  type Json = any
  const document = (name: string): Json =>
    JSON.parse(readFileSync(join(fixtures, `${name}.esm`), 'utf-8'))
  const flat = (doc: Json) => flatten(loadString(JSON.stringify(doc)))
  const refusal = (code: string, name: string) =>
    expect.objectContaining({ code, message: expect.stringContaining(name) })

  it.each(['Adv.Chem.a.nothing', 'Adv.Chem.z.flux', 'Adv.Chem.flux'])(
    'refuses a coupling endpoint that names no instance: %s',
    (name) => {
      const doc = document('read_by_full_name')
      doc.coupling[0].from = name
      expect(() => flat(doc)).toThrow(refusal('unresolved_scoped_ref', name))
    },
  )

  it('refuses a scope that a merge renames onto a subsystem', () => {
    const doc = document('state_merged_away_after')
    delete doc.models.Diag // it reads a name below `Adv.Other`
    doc.models.Adv.subsystems = {
      Other: { variables: { p: { type: 'parameter', default: 1 } }, equations: [] },
    }
    expect(() => flat(doc)).toThrow(refusal('placeholder_scope_name_taken', 'Adv.Other'))
  })

  it('gives two states merged into one a single scope', () => {
    const doc = document('state_merged_away_after')
    doc.coupling.push({ ...doc.coupling[1], translate: { 'Other.y': 'Chem.b' } })
    delete doc.models.Diag
    const { observedVariables, equations, metadata } = flat(doc)
    expect(Object.keys(observedVariables)).toEqual([
      'Adv.twice',
      'Adv.Other.y.flux',
      'Adv.Other.y.slope',
    ])
    expect(equations).toHaveLength(4)
    expect(metadata.mergedVariableRenames).toMatchObject({
      'Adv.flux': 'Adv.Other.y.flux',
      'Adv.Chem.a.flux': 'Adv.Other.y.flux',
      'Adv.Chem.b.flux': 'Adv.Other.y.flux',
    })
  })

  it('reads the one instance by the authored name in a coupling entry', () => {
    const doc = document('ambiguous_in_variable_map')
    delete doc.models.Chem.variables.b
    doc.models.Chem.equations.splice(1, 1)
    const kept = flat(doc).equations.find((eq) => eq.lhs === 'Diag.kept')
    expect(kept?.rhs).toEqual({ op: '*', args: [5, 'Adv.Chem.a.flux'] })
  })

  it('reads an instance in an event', () => {
    const several = document('event_several_states')
    const { variables, equations, continuous_events: events } = several.models.Adv
    const one = document('one_state')
    one.models.Adv.variables.count = variables.count
    one.models.Adv.equations.push(equations.at(-1))
    one.models.Adv.continuous_events = events
    const read = (doc: Json) => (flat(doc).continuousEvents[0]!.conditions[0] as Json).args[0]
    expect(read(one)).toBe('Adv.Chem.a.flux')

    events[0].conditions[0].args[0] = 'Adv.Chem.b.flux'
    expect(read(several)).toBe('Adv.Chem.b.flux')
    events[0].conditions[0].args[0] = 'Adv.Chem.c.flux'
    expect(() => read(several)).toThrow(refusal('unresolved_scoped_ref', 'Adv.Chem.c.flux'))
  })

  it('refuses the local name in an event after a merge renamed one of the scopes', () => {
    const doc = document('event_several_states')
    const merged = document('state_merged_away_after')
    doc.models.Other = merged.models.Other
    doc.coupling.push(merged.coupling[1])
    expect(() => flat(doc)).toThrow(refusal('placeholder_unknown_not_repeated', 'Adv.flux'))
  })

  it.each([
    { kind: 'condition', when: { op: '>', args: ['flux', 1] }, expression: 2 },
    { kind: 'schedule', times: [1], expression: 'flux' },
    {
      kind: 'schedule',
      times: [1],
      handler: { handler_id: 'h', read_vars: ['flux'], read_params: [] },
    },
    // In a conversion the file variable is the incoming data, here one with the
    // name of the parameter.
    {
      kind: 'data',
      source: 'load',
      from: { file_variable: 'held', unit_conversion: { op: '*', args: ['held', 'flux'] } },
    },
  ])('refuses an update of the operator that reads a repeated unknown: %o', (update) => {
    const updating = (name: string): Json => {
      const doc = document(name)
      doc.index_sets = { cell: { kind: 'interval', size: 2 } }
      doc.data_sources = {
        load: { kind: 'static', source: { url_template: 'file:///unused.nc' } },
      }
      doc.models.Adv.variables.held = {
        type: 'parameter',
        units: '1/s',
        shape: ['cell'],
        default: 0,
        update,
      }
      return doc
    }
    expect(() => flat(updating('several_states'))).toThrow(
      refusal('placeholder_unknown_not_repeated', 'Adv.flux'),
    )
    expect(() => flat(updating('no_state_left'))).toThrow(
      refusal('unresolved_scoped_ref', 'Adv.flux'),
    )
    const rule = flat(updating('one_state')).parameters['Adv.held']!.update as Json
    if (update.from) {
      expect(rule.from.unit_conversion.args).toEqual(['held', 'Adv.Chem.a.flux'])
    } else if (update.when) expect(rule.when.args[0]).toBe('Adv.Chem.a.flux')
    else if (update.expression) expect(rule.expression).toBe('Adv.Chem.a.flux')
  })

  it('gives each instance its own bound', () => {
    const doc = document('several_states')
    doc.models.Adv.variables.flux.ub = 'slope'
    expect(flat(doc).observedVariables['Adv.Chem.b.flux']!.ub).toBe('Adv.Chem.b.slope')
  })

  it('does not depend on the order of the entries', () => {
    const doc = document('read_by_full_name')
    const first = flat(doc).equations
    doc.coupling.reverse()
    expect(flat(doc).equations).toEqual(first)
  })
})
