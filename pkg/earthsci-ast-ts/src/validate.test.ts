/**
 * Tests for structural validation
 */

import { describe, it, expect } from 'vitest'
import { readdirSync, readFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { validate, validateText } from './validate.js'
import { loadString } from './parse.js'
import type { ValidationResult } from './validate.js'
import { loadFixture, readFixture, REPO_ROOT } from './test-helpers.js'

describe('Structural validation', () => {
  it.each([
    ['A/B', 'A~1B'],
    ['A~1B', 'A~01B'],
  ])('preserves the component name %s in diagnostics', (name, token) => {
    const component = {
      variables: { x: { type: 'unknown' } },
      equations: [{ lhs: 'x', rhs: 'missing' }],
    }
    const result = validate({
      esm: '2.7.0',
      metadata: { name: 'Pointer tokens' },
      models: { [name]: { ...component, subsystems: { [name]: component } } },
    })
    expect(result.schema_errors).toEqual([])
    expect(result.structural_errors).toEqual(
      expect.arrayContaining([
        expect.objectContaining({
          code: 'undefined_variable',
          path: `/models/${token}/equations/0/rhs`,
          message: `Variable "${name}.missing" referenced in equation is not declared`,
        }),
        expect.objectContaining({
          code: 'undefined_variable',
          path: `/models/${token}/subsystems/${token}/equations/0/rhs`,
          message: `Variable "${name}.${name}.missing" referenced in equation is not declared`,
        }),
      ]),
    )
  })

  it('qualifies a reference to a subsystem that shares its parent name', () => {
    const result = validate({
      esm: '2.7.0',
      metadata: { name: 'Local subsystem head' },
      models: {
        M: {
          variables: {},
          equations: [],
          subsystems: { M: { variables: {}, equations: [] } },
          discrete_events: [
            {
              name: 'update',
              trigger: { type: 'preset_times', times: [1] },
              affects: [{ lhs: 'M.missing', rhs: 0 }],
            },
          ],
        },
      },
    })
    expect(result.schema_errors).toEqual([])
    expect(result.structural_errors).toContainEqual(
      expect.objectContaining({
        code: 'event_var_undeclared',
        message: 'Variable "M.M.missing" in event affects is not declared',
        details: { variable: 'M.missing' },
      }),
    )
  })

  it('names the authored override key and its resolved target in shape findings', () => {
    const result = validateText(readFixture('invalid', 'inline_array_shape_mismatch_override.esm'))
    expect(result.structural_errors).toContainEqual(
      expect.objectContaining({
        path: '/models/TestModel/tests/0/parameter_overrides/k',
        code: 'inline_array_shape_mismatch',
        message: expect.stringContaining("Override 'k' for variable 'TestModel.k'"),
      }),
    )
  })

  it('keeps a transform loop variable inside its FAQ', () => {
    const doc = JSON.parse(readFixture('invalid', 'variable_map_transform_unscoped_reference.esm'))
    doc.esm = '2.4.0'
    const aggregate = {
      op: 'faq',
      args: [],
      output_idx: [],
      ranges: { i: [1, 2] },
      semiring: 'sum_product',
      expr: 'i',
    }
    const transform = { op: '+', args: ['Src.F', aggregate] }
    doc.coupling[0].transform = transform
    expect(validateText(JSON.stringify(doc)).structural_errors).toEqual([])
    transform.args.push('i')
    expect(validateText(JSON.stringify(doc)).structural_errors).toMatchObject([
      { code: 'undefined_variable', path: '/coupling/0/transform', details: { variable: 'i' } },
    ])
  })

  it('refuses array data on scalar overrides and accepts an array on a shaped target', () => {
    const result = validateText(readFixture('invalid', 'array_override_without_shape.esm'))
    expect(result.schema_errors).toEqual([])
    expect(result.structural_errors.map(({ code, path }) => [code, path])).toEqual([
      ['array_override_without_shape', '/models/M/tests/0/initial_conditions/y'],
      ['array_override_without_shape', '/models/M/tests/0/parameter_overrides/k'],
    ])
  })

  it('refuses a free time reference and admits dimension coordinates and FAQ loop variables', () => {
    const result = validateText(readFixture('invalid', 'reference_mentions_time.esm'))
    expect(result.schema_errors).toEqual([])
    expect(result.structural_errors.map(({ code, path }) => [code, path])).toEqual([
      ['reference_mentions_time', '/models/M/tests/0/assertions/0/reference'],
    ])
  })

  it('refuses the declared time variable and admits a parameter named t', () => {
    const result = validateText(readFixture('invalid', 'reference_mentions_renamed_time.esm'))
    expect(result.schema_errors).toEqual([])
    expect(result.structural_errors).toHaveLength(1)
    expect(result.structural_errors[0]).toMatchObject({
      code: 'reference_mentions_time',
      path: '/models/M/tests/0/assertions/0/reference',
      details: { variable: 's' },
    })
  })

  it('accepts only unique global parameter suffixes in assertion references', () => {
    const source = readFixture('valid', 'inline_test_reference_unique_parameter_suffix.esm')
    expect(validateText(source).structural_errors).toEqual([])
    const ambiguous = JSON.parse(source)
    ambiguous.models.R = structuredClone(ambiguous.models.P.subsystems.sub)
    ambiguous.models.S = {
      variables: { h: { type: 'parameter', default: 3, units: '1/s' } },
      equations: [],
    }
    ambiguous.coupling = [{ type: 'variable_map', from: 'S.h', to: 'R.g', transform: 'identity' }]
    expect(validate(ambiguous).structural_errors.map(({ code, path }) => [code, path])).toEqual([
      ['undefined_variable', '/models/P/tests/0/assertions/0/reference'],
    ])

    delete ambiguous.coupling
    ambiguous.models.R.variables.g.shape = ['x']
    ambiguous.models.R.variables.g.default = [1, 2, 3]
    expect(validate(ambiguous).structural_errors).toEqual([])
  })

  it('should detect equation count mismatch', () => {
    const data = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      models: {
        TestModel: {
          variables: {
            x: { type: 'unknown', default: 1.0 },
            y: { type: 'unknown', default: 2.0 },
          },
          equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 'y' }],
        },
      },
    }

    const result = validate(data)

    expect(result.is_valid).toBe(false)
    expect(result.structural_errors).toHaveLength(1)
    expect(result.structural_errors[0].code).toBe('equation_count_mismatch')
    expect(result.structural_errors[0].path).toBe('/models/TestModel')
    // The balance is UNKNOWNS against EQUATIONS — the only thing it could be
    // now that ODE-state-ness is derived from the very equations being counted.
    // The message names both counts, and `missing_equations_for` names the
    // unknowns nothing defines (the residue that carries what the retired
    // `missing_observed_expr` used to report).
    expect(result.structural_errors[0].message).toBe(
      'Number of equations (1) does not match number of unknowns (2)',
    )
    expect(result.structural_errors[0].details).toEqual({
      unknowns: ['x', 'y'],
      equations: 1,
      missing_equations_for: ['y'],
    })
    expect(result.unit_warnings).toBeDefined()
    expect(Array.isArray(result.unit_warnings)).toBe(true)
  })

  it('should detect undefined variable in equation', () => {
    const data = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      models: {
        TestModel: {
          variables: {
            x: { type: 'unknown', default: 1.0 },
          },
          equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 'undefined_var' }],
        },
      },
    }

    const result = validate(data)

    expect(result.is_valid).toBe(false)
    expect(result.structural_errors.some((err) => err.code === 'undefined_variable')).toBe(true)
    expect(result.unit_warnings).toBeDefined()
    expect(Array.isArray(result.unit_warnings)).toBe(true)
  })

  it('should detect undefined system in coupling', () => {
    const data = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      models: {
        TestModel: {
          variables: {
            x: { type: 'unknown', default: 1.0 },
          },
          equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 1.0 }],
        },
      },
      coupling: [
        {
          type: 'operator_compose',
          systems: ['TestModel', 'NonExistentModel'],
        },
      ],
    }

    const result = validate(data)

    expect(result.is_valid).toBe(false)
    expect(result.structural_errors.some((err) => err.code === 'undefined_system')).toBe(true)
    expect(result.unit_warnings).toBeDefined()
    expect(Array.isArray(result.unit_warnings)).toBe(true)
  })

  it('should detect null reaction', () => {
    const data = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      reaction_systems: {
        TestSystem: {
          species: {
            A: { default: 1.0 },
          },
          parameters: {
            k: { default: 0.1 },
          },
          reactions: [
            {
              id: 'R1',
              substrates: null,
              products: null,
              rate: 'k',
            },
          ],
        },
      },
    }

    const result = validate(data)

    expect(result.is_valid).toBe(false)
    expect(result.structural_errors.some((err) => err.code === 'null_reaction')).toBe(true)
    expect(result.unit_warnings).toBeDefined()
    expect(Array.isArray(result.unit_warnings)).toBe(true)
  })

  it('should detect undefined species in reaction', () => {
    const data = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      reaction_systems: {
        TestSystem: {
          species: {
            A: { default: 1.0 },
          },
          parameters: {
            k: { default: 0.1 },
          },
          reactions: [
            {
              id: 'R1',
              substrates: [{ species: 'B', stoichiometry: 1 }], // B not declared
              products: [{ species: 'A', stoichiometry: 1 }],
              rate: 'k',
            },
          ],
        },
      },
    }

    const result = validate(data)

    expect(result.is_valid).toBe(false)
    expect(result.structural_errors.some((err) => err.code === 'undefined_species')).toBe(true)
    expect(result.unit_warnings).toBeDefined()
    expect(Array.isArray(result.unit_warnings)).toBe(true)
  })

  it('should pass validation for valid data', () => {
    const data = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      models: {
        TestModel: {
          variables: {
            x: { type: 'unknown', default: 1.0 },
            y: { type: 'parameter', default: 2.0 },
          },
          equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 'y' }],
        },
      },
    }

    const result = validate(data)

    expect(result.is_valid).toBe(true)
    expect(result.structural_errors).toHaveLength(0)
    expect(result.unit_warnings).toBeDefined()
    expect(Array.isArray(result.unit_warnings)).toBe(true)
  })

  it('should include unit_warnings field in ValidationResult', () => {
    const data = {
      esm: '1.0.0',
      metadata: { name: 'test' },
      models: {
        TestModel: {
          variables: {
            x: { type: 'unknown', default: 1.0 },
          },
          equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 1.0 }],
        },
      },
    }

    const result = validate(data)

    // Ensure the ValidationResult has all required fields per spec Section 3.4
    expect(result).toHaveProperty('is_valid')
    expect(result).toHaveProperty('schema_errors')
    expect(result).toHaveProperty('structural_errors')
    expect(result).toHaveProperty('unit_warnings')
    expect(Array.isArray(result.unit_warnings)).toBe(true)
  })

  it('rejects reaction rate with stoichiometry mismatch (unit_inconsistency)', () => {
    // 2nd-order A + B -> C with a 1st-order rate constant (1/s) —
    // the reference fixture for the cross-binding dimensional check.
    const data = {
      esm: '1.0.0',
      metadata: { name: 'BadReactions' },
      reaction_systems: {
        BadReactions: {
          species: {
            A: { units: 'mol/L', default: 1.0 },
            B: { units: 'mol/L', default: 1.0 },
            C: { units: 'mol/L', default: 0.0 },
          },
          parameters: {
            k: { units: '1/s', default: 0.1 },
          },
          reactions: [
            {
              id: 'R1',
              substrates: [
                { species: 'A', stoichiometry: 1 },
                { species: 'B', stoichiometry: 1 },
              ],
              products: [{ species: 'C', stoichiometry: 1 }],
              rate: 'k',
            },
          ],
        },
      },
    }

    const result = validate(data)

    expect(result.is_valid).toBe(false)
    const err = result.structural_errors.find((e) => e.code === 'unit_inconsistency')
    expect(err).toBeDefined()
    expect(err!.path).toBe('/reaction_systems/BadReactions/reactions/0')
    expect(err!.message).toBe(
      'Reaction rate expression has incompatible units for reaction stoichiometry',
    )
    expect(err!.details).toEqual({
      reaction_id: 'R1',
      rate_units: '1/s',
      expected_rate_units: 'L/(mol*s)',
      reaction_order: 2,
    })
  })

  it('accepts reaction rate with matching stoichiometry (2nd-order)', () => {
    // ESM rate fields hold the rate CONSTANT (dims = conc^(1-order)/time);
    // the integrator multiplies by substrate concentrations at evaluation
    // time. So a 2nd-order constant must carry L/mol/s ≡ L/(mol*s) dims.
    const data = {
      esm: '1.0.0',
      metadata: { name: 'GoodReactions' },
      reaction_systems: {
        GoodReactions: {
          species: {
            A: { units: 'mol/L', default: 1.0 },
            B: { units: 'mol/L', default: 1.0 },
            C: { units: 'mol/L', default: 0.0 },
          },
          parameters: {
            // L/mol/s equals L/(mol*s) dimensionally; the current parseUnit
            // does not accept parenthesized denominators so we use the
            // linear form.
            k: { units: 'L/mol/s', default: 0.1 },
          },
          reactions: [
            {
              id: 'R1',
              substrates: [
                { species: 'A', stoichiometry: 1 },
                { species: 'B', stoichiometry: 1 },
              ],
              products: [{ species: 'C', stoichiometry: 1 }],
              rate: 'k',
            },
          ],
        },
      },
    }

    const result = validate(data)
    expect(result.structural_errors.some((e) => e.code === 'unit_inconsistency')).toBe(false)
  })

  it('skips stoichiometry check when first substrate is dimensionless (mol/mol)', () => {
    // Atmospheric-chemistry convention: a 1/s rate constant with
    // mole-fraction species is well-formed because the rate expression
    // typically carries a number-density factor.
    const data = {
      esm: '1.0.0',
      metadata: { name: 'DimlessReactions' },
      reaction_systems: {
        DimlessReactions: {
          species: {
            A: { units: 'mol/mol', default: 1.0 },
            B: { units: 'mol/mol', default: 1.0 },
            C: { units: 'mol/mol', default: 0.0 },
          },
          parameters: {
            k: { units: '1/s', default: 0.1 },
          },
          reactions: [
            {
              id: 'R1',
              substrates: [
                { species: 'A', stoichiometry: 1 },
                { species: 'B', stoichiometry: 1 },
              ],
              products: [{ species: 'C', stoichiometry: 1 }],
              rate: 'k',
            },
          ],
        },
      },
    }

    const result = validate(data)
    expect(result.structural_errors.some((e) => e.code === 'unit_inconsistency')).toBe(false)
  })

  // units_dimensional_constant_error.esm declares the ideal gas constant 'R'
  // with units 'kcal/mol' — missing the temperature dimension (canonical is
  // 'J/(mol*K)'). Must be rejected as a structural unit_inconsistency error
  // at the usage site `gas_law_calculation` (mirrors Python's
  // units.UnitValidator._check_physical_constants, gt-3tgv).
  it('should reject units_dimensional_constant_error.esm with unit_inconsistency at usage site', () => {
    const content = readFixture('invalid', 'units_dimensional_constant_error.esm')
    const result = validateText(content)
    expect(result.is_valid).toBe(false)
    const err = result.structural_errors.find(
      (e) =>
        e.code === 'unit_inconsistency' &&
        e.message === 'Physical constant used with incorrect dimensional analysis',
    )
    expect(err).toBeDefined()
    expect(err!.path).toBe('/models/ConstantUnitsModel/variables/gas_law_calculation')
    expect(err!.details.constant_name).toBe('R')
    expect(err!.details.constant_description).toBe('ideal gas constant')
    expect(err!.details.declared_units).toBe('kcal/mol')
    expect(err!.details.canonical_units).toBe('J/(mol*K)')
  })
})
describe('variable_map expression transforms (schema widening)', () => {
  const exprTransformFile = () => ({
    esm: '1.0.0',
    metadata: { name: 'vm_expr_transform' },
    models: {
      Src: {
        variables: { F: { type: 'unknown', default: 1.0 } },
        equations: [{ lhs: { op: 'D', args: ['F'], wrt: 't' }, rhs: 0 }],
      },
      Sink: {
        variables: { offset: { type: 'parameter', default: 0.5 } },
        equations: [],
      },
    },
    coupling: [
      {
        type: 'variable_map',
        from: 'Src.F',
        to: 'Sink.offset',
        transform: {
          op: '+',
          args: [{ op: '*', args: [2.0, 'Src.F'] }, 'Sink.offset'],
        },
      },
    ],
  })

  it('accepts an object (Expression) transform', () => {
    const result = validate(exprTransformFile())

    expect(result.schema_errors).toEqual([])
    expect(result.structural_errors).toEqual([])
    expect(result.is_valid).toBe(true)
  })

  it('rejects a non-enum bare string transform', () => {
    const data = exprTransformFile()
    ;(data.coupling[0] as any).transform = 'bogus_name'

    const result = validate(data)

    expect(result.is_valid).toBe(false)
    expect(result.schema_errors.length).toBeGreaterThan(0)
    expect(result.schema_errors.some((e) => e.path.includes('/coupling/0'))).toBe(true)
  })

  it('rejects factor alongside an Expression transform', () => {
    const data = exprTransformFile()
    ;(data.coupling[0] as any).factor = 2.0

    const result = validate(data)

    expect(result.is_valid).toBe(false)
    expect(result.schema_errors.length).toBeGreaterThan(0)
    expect(result.schema_errors.some((e) => e.path.includes('/coupling/0'))).toBe(true)
  })
})

describe('scoped-reference split keeps the full variable path (splitScopedRef)', () => {
  // Regression for the split('.', 2) truncation bug: the head/remainder split of
  // a scoped reference must keep EVERY trailing segment — "Meteo.Layer.temp"
  // splits as ["Meteo", "Layer.temp"], not ["Meteo", "Layer"] — so a deep
  // reference is navigated all the way down instead of being cut off after one
  // step. Mirrors Go's strings.SplitN(from, ".", 2) remainder semantics.
  //
  // In 0.x this was pinned through a DATA LOADER ref ("Weather.deep.path") and
  // the `undefined_data_loader_variable` code. From 1.0.0 a data source is not
  // a coupling endpoint, exposes no variables, and is not a scoped-name path
  // root (esm-spec §5.5), so that code is retired and the shape it described no
  // longer exists. The split semantics survive unchanged, and are pinned here
  // where deep references actually live: a chain of model subsystems.
  const deepRefFile = (from: string) => ({
    esm: '1.0.0',
    metadata: { name: 'split_scoped_ref' },
    models: {
      M: {
        variables: { x: { type: 'unknown', default: 0.0 } },
        equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 0 }],
      },
      Meteo: {
        variables: {},
        equations: [],
        subsystems: {
          Layer: {
            variables: { temp: { type: 'unknown', units: 'K', default: 300 } },
            equations: [{ lhs: { op: 'D', args: ['temp'], wrt: 't' }, rhs: 0 }],
          },
        },
      },
    },
    coupling: [{ type: 'variable_map', from, to: 'M.x', transform: 'param_to_var' }],
  })

  it('navigates the whole dotted remainder of a 3-segment from-ref', () => {
    // `Meteo.Layer.temp` resolves only if the remainder "Layer.temp" survives
    // the split intact: truncating to "Layer" would look for a VARIABLE named
    // "Layer" on `Meteo` and report a spurious unresolved reference.
    const result = validate(deepRefFile('Meteo.Layer.temp'))

    expect(result.structural_errors.filter((e) => e.code === 'unresolved_scoped_ref')).toEqual([])
    expect(result.is_valid).toBe(true)
  })

  it('reports the leaf name and the full reference when a deep ref does not resolve', () => {
    const result = validate(deepRefFile('Meteo.Layer.missing_var'))

    expect(result.is_valid).toBe(false)
    const err = result.structural_errors.find((e) => e.code === 'unresolved_scoped_ref')
    expect(err).toBeDefined()
    expect(err!.path).toBe('/coupling/0/from')
    // The undefined NAME is the leaf; the whole dotted path is kept alongside it
    // so a reader can see which chain was walked.
    expect(err!.details.variable).toBe('missing_var')
    expect(err!.details.reference).toBe('Meteo.Layer.missing_var')
    expect(err!.details.system).toBe('Meteo')
  })

  it('refuses a data SOURCE as a coupling endpoint (it is not a path root)', () => {
    // The 1.0.0 replacement for the retired `undefined_data_loader_variable`:
    // `Weather.T` no longer names anything, because a `data_sources` entry is
    // not a component and heads no scope. A model consumes it through a
    // parameter `update`, never through a coupling entry.
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'source_is_not_an_endpoint' },
      models: {
        M: {
          variables: { x: { type: 'unknown', default: 0.0 } },
          equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 0 }],
        },
      },
      data_sources: {
        Weather: {
          kind: 'grid',
          source: { url_template: '/data/weather_{date:%Y%m%d}.nc' },
        },
      },
      coupling: [{ type: 'variable_map', from: 'Weather.T', to: 'M.x', transform: 'param_to_var' }],
    })

    expect(result.is_valid).toBe(false)
    const err = result.structural_errors.find((e) => e.code === 'unresolved_scoped_ref')
    expect(err).toBeDefined()
    expect(err!.path).toBe('/coupling/0/from')
    expect(err!.details.reference).toBe('Weather.T')
    expect(err!.details.system).toBe('Weather')
  })

  it('reports `data_source_undefined` when a parameter update names no declared source', () => {
    // The other half of the replacement: naming a source is now a parameter's
    // `update.source`, and that string is schema-valid whatever it says — so
    // the existence check is structural.
    const file = (source: string) => ({
      esm: '1.0.0',
      metadata: { name: 'source_ref' },
      models: {
        M: {
          variables: {
            x: { type: 'unknown', default: 0.0 },
            T: {
              type: 'parameter',
              units: 'K',
              shape: [],
              update: { kind: 'data', source, from: { file_variable: 'T2M' } },
            },
          },
          equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 0 }],
        },
      },
      data_sources: {
        Weather: {
          kind: 'grid',
          source: { url_template: '/data/weather_{date:%Y%m%d}.nc' },
        },
      },
    })

    expect(validate(file('Weather')).is_valid).toBe(true)

    const result = validate(file('Nowhere'))
    expect(result.is_valid).toBe(false)
    const err = result.structural_errors.find((e) => e.code === 'data_source_undefined')
    expect(err).toBeDefined()
    expect(err!.path).toBe('/models/M/variables/T/update')
    expect(err!.details).toMatchObject({
      variable: 'T',
      source: 'Nowhere',
      available_sources: ['Weather'],
    })
  })
})

describe('validate(str) JSON parsing (shared losslessJsonParse routing)', () => {
  // validate() parses string input through the same `losslessJsonParse`
  // machinery `loadString()` uses (tagged leaves stripped back to plain numbers),
  // rather than a divergent bare `JSON.parse`. A malformed string is still
  // reported in the historical `json_parse_error` envelope — same code,
  // empty-string document-root path, `details.error` shape, and `Invalid JSON: `
  // message prefix.
  it('reports malformed JSON in the json_parse_error envelope', () => {
    const result = validateText('{ "esm": "1.0.0", ')

    expect(result.is_valid).toBe(false)
    expect(result.structural_errors).toEqual([])
    expect(result.unit_warnings).toEqual([])
    expect(result.schema_errors).toHaveLength(1)
    const err = result.schema_errors[0]
    expect(err.code).toBe('json_parse_error')
    expect(err.path).toBe('')
    expect(err.message.startsWith('Invalid JSON: ')).toBe(true)
    expect(typeof err.details.error).toBe('string')
    expect(err.message).toBe(`Invalid JSON: ${err.details.error}`)
  })

  it('rejects trailing content after the JSON document', () => {
    const result = validateText('{"esm":"1.0.0","metadata":{"name":"x"}} trailing')

    expect(result.is_valid).toBe(false)
    expect(result.schema_errors).toHaveLength(1)
    expect(result.schema_errors[0].code).toBe('json_parse_error')
  })

  it('parses a valid string identically to the equivalent object', () => {
    const obj = {
      esm: '1.0.0',
      metadata: { name: 'parse_parity' },
      models: {
        M: {
          variables: {
            x: { type: 'unknown', default: 1.0 },
            k: { type: 'parameter', default: 2.0 },
          },
          equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 'k' }],
        },
      },
    }

    const fromString = validateText(JSON.stringify(obj))
    const fromObject = validate(obj)

    // Routing the string through the lossless parser (then stripping tagged
    // leaves back to plain numbers) yields the same result as the object path.
    expect(fromString).toEqual(fromObject)
    expect(fromString.is_valid).toBe(true)
    expect(fromString.structural_errors).toEqual([])
  })
})

/**
 * The six checker bugs where the SPEC sanctions what the checker rejected. Each
 * was proved a CHECKER bug (not a fixture bug) against the shared corpus: the
 * named valid fixture is pinned VALID and was being rejected.
 */
describe('spec-sanctioned constructs the checker used to reject', () => {
  it('(a) treats the independent variable and spatial coordinates as implicitly declared', () => {
    // Spec §5.3's own example writes `t` with no declaration; a spatial
    // coordinate is referenced by name and declared nowhere (§11: a domain
    // carries no grid). Fixtures: cadence/pure_pointwise.esm (t),
    // initial_conditions/expression_ignition_front_1d.esm (x).
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'implicit-coords' },
      models: {
        M: {
          variables: { u: { type: 'unknown', units: '1' }, A: { type: 'parameter', default: 1 } },
          equations: [
            {
              lhs: { op: 'D', args: ['u'], wrt: 't' },
              // `t` (independent variable) and `x` (spatial coordinate): neither
              // is declared, and neither is an undefined variable.
              rhs: { op: '*', args: ['A', { op: 'sin', args: [{ op: '+', args: ['t', 'x'] }] }] },
            },
          ],
        },
      },
    })
    expect(result.structural_errors.filter((e) => e.code === 'undefined_variable')).toEqual([])
  })

  it('(a) honours a domain that renames the independent variable', () => {
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'renamed-time' },
      domain: { independent_variable: 'time' },
      models: {
        M: {
          variables: { u: { type: 'unknown', units: '1' } },
          equations: [
            { lhs: { op: 'D', args: ['u'], wrt: 'time' }, rhs: { op: '*', args: [-1, 'time'] } },
          ],
        },
      },
    })
    expect(result.structural_errors.filter((e) => e.code === 'undefined_variable')).toEqual([])
  })

  it('(b) accepts the _var placeholder in event affects of a coupled model', () => {
    // Spec §6.4: "_var" is substituted with each matching state variable when
    // coupled via operator_compose. Fixture: full_coupled.esm.
    const file = {
      esm: '1.0.0',
      metadata: { name: 'op-style' },
      models: {
        Transport: {
          variables: { u: { type: 'unknown', units: '1' } },
          equations: [{ lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 }],
          continuous_events: [
            {
              name: 'clamp',
              conditions: [{ op: '-', args: ['u', 0.001] }],
              affects: [{ lhs: '_var', rhs: 0.001 }],
              affect_neg: [{ lhs: '_var', rhs: 0 }],
            },
          ],
        },
        Chem: { variables: {}, equations: [] },
      },
      coupling: [{ type: 'operator_compose', systems: ['Chem', 'Transport'] }],
    }
    const result = validate(file)
    expect(result.structural_errors.filter((e) => e.code === 'event_var_undeclared')).toEqual([])

    // ...but a genuinely undeclared target is still flagged, coupled or not.
    const bad = structuredClone(file)
    bad.models.Transport.continuous_events[0].affects[0].lhs = 'nonexistent_var'
    expect(validate(bad).structural_errors.some((e) => e.code === 'event_var_undeclared')).toBe(
      true,
    )
  })

  it('(c) resolves scoped references at ARBITRARY depth in coupling', () => {
    // Spec §4.6. Fixture: scoped_refs_coupling.esm, whose variable_map reads
    // `Meteorology.Temperature.surface_temp` (3 levels) and whose `couple`
    // entry names the SUBSYSTEM `Meteorology.Temperature`.
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'deep-scope' },
      models: {
        Chem: { variables: { T: { type: 'parameter', units: 'K', default: 300 } }, equations: [] },
        Meteorology: {
          variables: {},
          equations: [],
          subsystems: {
            Temperature: {
              variables: { surface_temp: { type: 'unknown', units: 'K' } },
              equations: [{ lhs: { op: 'D', args: ['surface_temp'], wrt: 't' }, rhs: 0 }],
            },
          },
        },
      },
      coupling: [
        {
          type: 'variable_map',
          from: 'Meteorology.Temperature.surface_temp',
          to: 'Chem.T',
          transform: 'param_to_var',
        },
        { type: 'couple', systems: ['Chem', 'Meteorology.Temperature'] },
      ],
    })
    expect(result.structural_errors).toEqual([])

    // A deep path that does NOT exist is still unresolved.
    const bad = validate({
      esm: '1.0.0',
      metadata: { name: 'deep-scope-bad' },
      models: {
        Chem: { variables: { T: { type: 'parameter', units: 'K', default: 300 } }, equations: [] },
        Meteorology: { variables: {}, equations: [] },
      },
      coupling: [
        {
          type: 'variable_map',
          from: 'Meteorology.Temperature.surface_temp',
          to: 'Chem.T',
          transform: 'param_to_var',
        },
      ],
    })
    expect(bad.structural_errors.some((e) => e.code === 'unresolved_scoped_ref')).toBe(true)
  })

  it('keeps a free rate name visible beside a FAQ that binds it', () => {
    const sum = {
      op: 'faq',
      args: [],
      output_idx: [],
      ranges: { k: [1, 2] },
      expr: { op: 'index', args: ['A', 'k'] },
    }
    const result = validate({
      esm: '2.7.0',
      metadata: { name: 'RateScope' },
      reaction_systems: {
        Chem: {
          species: { A: { units: '1' } },
          parameters: {},
          reactions: [
            {
              id: 'r1',
              substrates: [{ species: 'A', stoichiometry: 1 }],
              products: null,
              rate: { op: '+', args: ['k', sum] },
            },
          ],
        },
      },
    })
    expect(result.structural_errors).toContainEqual(
      expect.objectContaining({
        code: 'undefined_parameter',
        path: '/reaction_systems/Chem/reactions/0/rate',
        details: { variable: 'k', reaction_id: 'r1' },
      }),
    )
  })

  it('(d) allows a scoped reference in a reaction rate', () => {
    // Fixture: events_cross_system.esm — an Arrhenius rate reading another
    // system's temperature.
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'cross-system-rate' },
      models: {
        // `T` is an unknown, so it needs its own equation: from 1.0.0 the
        // balance check counts unknowns against equations, and a declared
        // unknown with no equation is `equation_count_mismatch`.
        Met: {
          variables: { T: { type: 'unknown', units: 'K' } },
          equations: [{ lhs: { op: 'D', args: ['T'], wrt: 't' }, rhs: 0 }],
        },
      },
      reaction_systems: {
        Chem: {
          species: { A: { units: 'mol/m^3' }, B: { units: 'mol/m^3' } },
          parameters: { k: { units: '1/s', default: 1 } },
          reactions: [
            {
              id: 'r1',
              substrates: [{ species: 'A', stoichiometry: 1 }],
              products: [{ species: 'B', stoichiometry: 1 }],
              // The rate reads Met.T — another system's variable.
              rate: { op: '*', args: ['k', 'A', { op: '/', args: ['Met.T', 'Met.T'] }] },
            },
          ],
        },
      },
    })
    expect(result.structural_errors.filter((e) => e.code === 'undefined_parameter')).toEqual([])

    // An unresolvable scoped rate reference is still reported.
    const bad = validate({
      esm: '1.0.0',
      metadata: { name: 'cross-system-rate-bad' },
      reaction_systems: {
        Chem: {
          species: { A: { units: 'mol/m^3' } },
          parameters: { k: { units: '1/s', default: 1 } },
          reactions: [
            {
              id: 'r1',
              substrates: [{ species: 'A', stoichiometry: 1 }],
              products: null,
              rate: { op: '*', args: ['k', 'Nowhere.T'] },
            },
          ],
        },
      },
    })
    expect(bad.structural_errors.some((e) => e.code === 'unresolved_scoped_ref')).toBe(true)
  })

  it('(e) balances a nonlinear system by UNKNOWNS vs EQUATIONS', () => {
    // Fixture: nonlinear_isorropia_shape.esm — 2 unknowns, 2 algebraic
    // equations, the second of which has a PRODUCT LHS (`H*H*SO4 = Ksp`) that
    // credits no variable under the ODE rule.
    const balanced = validate({
      esm: '1.0.0',
      metadata: { name: 'equilibrium' },
      models: {
        Eq: {
          system_kind: 'nonlinear',
          variables: {
            H: { type: 'unknown', units: 'mol/m^3' },
            SO4: { type: 'unknown', units: 'mol/m^3' },
            Ksp: { type: 'parameter', units: 'mol^3/m^9', default: 1 },
          },
          equations: [
            { lhs: 'H', rhs: { op: '*', args: [2, 'SO4'] } },
            { lhs: { op: '*', args: ['H', 'H', 'SO4'] }, rhs: 'Ksp' },
          ],
        },
      },
    })
    expect(balanced.structural_errors.filter((e) => e.code === 'equation_count_mismatch')).toEqual(
      [],
    )

    // An UNDER-determined algebraic system is still a mismatch: 2 unknowns, 1 eq.
    const underdetermined = validate({
      esm: '1.0.0',
      metadata: { name: 'equilibrium-bad' },
      models: {
        Eq: {
          system_kind: 'nonlinear',
          variables: {
            H: { type: 'unknown', units: 'mol/m^3' },
            SO4: { type: 'unknown', units: 'mol/m^3' },
          },
          equations: [{ lhs: 'H', rhs: { op: '*', args: [2, 'SO4'] } }],
        },
      },
    })
    expect(
      underdetermined.structural_errors.some((e) => e.code === 'equation_count_mismatch'),
    ).toBe(true)
  })

  it('(g) treats a construct-BOUND loop index as in scope, without allowlisting letters', () => {
    // A `faq` binds its `output_idx` / `ranges` names, and an `index`
    // element position is a bound index. Those names are in scope inside the
    // construct's body and are never `undefined_variable`. Critically, the scope
    // is derived from the BINDERS actually present — not from a list of
    // single-letter names — so an unbound name is still reported even when it
    // sits in the very same body.
    const boundIndex = validate({
      esm: '1.1.0',
      metadata: { name: 'bound-index' },
      models: {
        M: {
          variables: {
            u: { type: 'unknown', units: '1', shape: ['cells'] },
            k: { type: 'parameter', units: '1/s', default: 1 },
          },
          equations: [
            {
              lhs: {
                op: 'faq',
                args: [],
                output_idx: ['i'],
                ranges: { i: [1, 3] },
                expr: { op: 'D', args: [{ op: 'index', args: ['u', 'i'] }], wrt: 't' },
              },
              rhs: {
                op: 'faq',
                args: [],
                output_idx: ['i'],
                ranges: { i: [1, 3] },
                // `i` is bound by the enclosing aggregate; `k` and `u` are declared.
                expr: { op: '*', args: ['k', { op: 'index', args: ['u', 'i'] }] },
              },
            },
          ],
        },
      },
      index_sets: { cells: { kind: 'interval', size: 3 } },
    })
    expect(boundIndex.structural_errors.filter((e) => e.code === 'undefined_variable')).toEqual([])

    // An UNBOUND name inside the same aggregate body is still undefined — the
    // binder set is derived, not an allowlist. `j` is a single letter and is NOT
    // excused.
    const unbound = validate({
      esm: '1.1.0',
      metadata: { name: 'unbound-index' },
      models: {
        M: {
          variables: {
            u: { type: 'unknown', units: '1', shape: ['cells'] },
          },
          equations: [
            {
              lhs: {
                op: 'faq',
                args: [],
                output_idx: ['i'],
                ranges: { i: [1, 3] },
                expr: { op: 'D', args: [{ op: 'index', args: ['u', 'i'] }], wrt: 't' },
              },
              rhs: {
                op: 'faq',
                args: [],
                output_idx: ['i'],
                ranges: { i: [1, 3] },
                // `j` is bound by nothing, and `undefined_xyz` is not declared.
                expr: { op: '*', args: ['j', 'undefined_xyz'] },
              },
            },
          ],
        },
      },
      index_sets: { cells: { kind: 'interval', size: 3 } },
    })
    const undefinedNames = unbound.structural_errors
      .filter((e) => e.code === 'undefined_variable')
      .map((e) => (e.details as { variable: string }).variable)
      .sort()
    expect(undefinedNames).toEqual(['j', 'undefined_xyz'])
  })

  it('(f) emits the canonical subsystem-ref code', () => {
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'unresolved-ref' },
      models: {
        Atmosphere: {
          variables: { temp: { type: 'parameter', units: 'K', default: 300 } },
          equations: [],
          subsystems: { Missing: { ref: './does_not_exist.esm' } },
        },
      },
    })
    const refErrors = result.structural_errors.filter((e) => e.code === 'unresolved_subsystem_ref')
    expect(refErrors).toHaveLength(1)
    expect(refErrors[0].path).toBe('/models/Atmosphere/subsystems/Missing')
    expect(refErrors[0].details).toMatchObject({
      ref: './does_not_exist.esm',
      subsystem: 'Missing',
      parent_model: 'Atmosphere',
    })
  })

  it.each([
    ['TestModel', 'c', '/models/TestModel/variables/c'],
    ['A/B', 'c~1', '/models/A~1B/variables/c~01'],
  ])('reports one unit_parse_error at the variable in model %s', (model, variable, path) => {
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'bad-unit' },
      models: {
        [model]: {
          variables: { [variable]: { type: 'unknown', units: 'not_a_unit' } },
          equations: [{ lhs: { op: 'D', args: [variable], wrt: 't' }, rhs: 0 }],
        },
      },
    })
    expect(result.schema_errors).toEqual([])
    const parseErrors = result.structural_errors.filter((e) => e.code === 'unit_parse_error')
    expect(parseErrors).toHaveLength(1)
    expect(parseErrors[0].path).toBe(path)
    expect(parseErrors[0].details).toMatchObject({ variable, units: 'not_a_unit' })
  })
})

/**
 * esm-spec §4.9.1.1 — a DECLARATION may not spell a globally-scoped name.
 *
 * The independent variable and the §6.4 `_var` placeholder are in scope in every
 * component and resolve BY NAME, ahead of the declaration maps, so a declaration
 * spelled with one of them is unreachable: the implicit symbol shadows it, not
 * the other way round. Issue #200 — a fuel time-lag constant declared as `t`
 * validated clean, then silently became the simulation clock.
 */
/**
 * esm-spec §6.3 — inline array data is only a SHAPED variable's value. On a
 * variable with no `shape` there is nothing for the array to fill, so
 * `array_default_without_shape` rejects the declaration at load.
 */
describe('array default without shape (§6.3)', () => {
  it('rejects an unshaped parameter and a subsystem unknown, not the shaped control', () => {
    const text = readFileSync(
      join(REPO_ROOT, 'tests', 'invalid', 'array_default_without_shape.esm'),
      'utf8',
    )
    const result = validateText(text)
    expect(result.is_valid).toBe(false)
    const found = result.structural_errors
      .filter((e) => e.code === 'array_default_without_shape')
      .map((e) => [e.path, (e.details as Record<string, unknown>).variable_type])
      .sort()
    expect(found).toEqual([
      ['/models/Decay/subsystems/Inner/variables/x/default', 'unknown'],
      ['/models/Decay/variables/k/default', 'parameter'],
    ])
  })
})

/**
 * esm-spec §6.3, §6.6.2, §6.6.5 convention 1, §4.7: inline array data must
 * match its declared shape, `coords` must name one cell, and a node `id` is
 * unique per document. Each fixture pins every (code, path) it reports.
 */
describe('inline array shape, assertion coords and node ids (§6.3, §6.6.5, §4.7)', () => {
  const pinned = JSON.parse(
    readFileSync(join(REPO_ROOT, 'tests', 'invalid', 'expected_errors.json'), 'utf8'),
  ) as Record<string, { structural_errors: { code: string; path: string }[] }>
  const pairs = (errors: { code: string; path: string }[]): string[] =>
    errors.map(({ code, path }) => `${code} @ ${path}`).sort()

  it.each([
    'inline_array_shape_mismatch_default.esm',
    'inline_array_shape_mismatch_override.esm',
    'inline_array_shape_mismatch_initial_condition.esm',
    'assertion_coords_invalid_unknown_key.esm',
    'assertion_coords_invalid_out_of_range.esm',
    'assertion_coords_invalid_unpinned_dimension.esm',
    'duplicate_node_id.esm',
    'duplicate_subsystem_node_id.esm',
  ])('%s reports exactly its pinned errors', (name) => {
    const result = validateText(readFixture('invalid', name))
    expect(result.schema_errors).toEqual([])
    expect(pairs(result.structural_errors)).toEqual(pairs(pinned[name].structural_errors))
  })

  it('leaves a shape over a derived axis to the build', () => {
    const text = readFileSync(
      join(
        REPO_ROOT,
        'tests',
        'conformance',
        'pde_inline_array_overrides',
        'fixtures',
        'derived_axis_default_mismatch.esm',
      ),
      'utf8',
    )
    expect(validateText(text).structural_errors).toEqual([])
  })

  it('leaves an axis sized by a data source extent to the build', () => {
    const doc = JSON.parse(readFixture('invalid', 'inline_array_shape_mismatch_default.esm'))
    doc.data_sources = {
      recs: {
        kind: 'points',
        source: { url_template: 'file:///data/recs.nc' },
        extent: { metaparameter: 'NX' },
      },
    }
    expect(validate(doc).structural_errors).toEqual([])
  })

  it('admits an unpinned axis of extent 1 and skips coords on an axis sized at build', () => {
    const doc = JSON.parse(
      readFixture('invalid', 'assertion_coords_invalid_unpinned_dimension.esm'),
    )
    doc.metaparameters.NX.default = 1
    expect(validate(doc).structural_errors).toEqual([])
    const out = JSON.parse(readFixture('invalid', 'assertion_coords_invalid_out_of_range.esm'))
    out.data_sources = {
      recs: {
        kind: 'points',
        source: { url_template: 'file:///data/recs.nc' },
        extent: { metaparameter: 'NX' },
      },
    }
    expect(validate(out).structural_errors).toEqual([])
  })
})

describe('reserved declaration names (§4.9.1.1)', () => {
  const reserved = (result: ValidationResult) =>
    result.structural_errors.filter((e) => e.code === 'reserved_variable_name')

  it('rejects an observed unknown named after the independent variable', () => {
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'observed-named-t' },
      models: {
        FuelMoisture: {
          variables: {
            m: { type: 'unknown', units: '1', default: 0.1 },
            t: { type: 'unknown', units: 's' },
            tau: { type: 'parameter', units: 's', default: 3600 },
          },
          equations: [
            {
              lhs: { op: 'D', args: ['m'], wrt: 't' },
              rhs: { op: '/', args: [{ op: '-', args: [0.3, 'm'] }, 't'] },
            },
            { lhs: 't', rhs: 'tau' },
          ],
        },
      },
    })
    expect(result.is_valid).toBe(false)
    const errors = reserved(result)
    expect(errors).toHaveLength(1)
    expect(errors[0].path).toBe('/models/FuelMoisture/variables/t')
    expect(errors[0].details).toMatchObject({ name: 't', reserved_as: 'independent_variable' })
  })

  it('rejects a parameter named after the §6.4 operator placeholder', () => {
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'param-named-var' },
      models: {
        M: {
          variables: {
            u: { type: 'unknown', units: '1' },
            _var: { type: 'parameter', units: '1', default: 1 },
          },
          equations: [{ lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 }],
        },
      },
    })
    const errors = reserved(result)
    expect(errors).toHaveLength(1)
    expect(errors[0].path).toBe('/models/M/variables/_var')
    expect(errors[0].details).toMatchObject({ name: '_var', reserved_as: 'operator_placeholder' })
  })

  it('covers a reaction system’s species and parameters', () => {
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'reaction-named-t' },
      reaction_systems: {
        R: {
          species: { t: { units: 'mol/mol', default: 1e-9 }, P: { units: 'mol/mol', default: 0 } },
          parameters: { t: { units: 'K', default: 298.15 } },
          reactions: [
            {
              id: 'R1',
              substrates: [{ species: 't', stoichiometry: 1 }],
              products: [{ species: 'P', stoichiometry: 1 }],
              rate: 1.0,
            },
          ],
        },
      },
    })
    const paths = reserved(result)
      .map((e) => e.path)
      .sort()
    expect(paths).toEqual(['/reaction_systems/R/parameters/t', '/reaction_systems/R/species/t'])
  })

  it('follows domain.independent_variable rather than the literal "t"', () => {
    const doc = (declared: string) => ({
      esm: '1.0.0',
      metadata: { name: 'renamed' },
      domain: { independent_variable: 's' },
      models: {
        M: {
          system_kind: 'nonlinear' as const,
          variables: {
            y: { type: 'unknown' as const, units: '1' },
            [declared]: { type: 'parameter' as const, units: 'K', default: 288 },
          },
          equations: [{ lhs: 'y', rhs: 1.0 }],
        },
      },
    })
    // The rename MOVES the rejection onto `s` ...
    const renamed = reserved(validate(doc('s')))
    expect(renamed).toHaveLength(1)
    expect(renamed[0].path).toBe('/models/M/variables/s')
    // ... and FREES `t`, which is then an ordinary name.
    expect(reserved(validate(doc('t')))).toEqual([])
  })

  it('covers an inline subsystem, at any depth', () => {
    // A subsystem is a model, and a MOUNTED subsystem is the exact shape issue
    // #200 was reported in — a scan of only the top-level `models` map accepted
    // the offending document.
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'subsystem-named-t' },
      models: {
        Parent: {
          system_kind: 'nonlinear',
          variables: { y: { type: 'unknown', units: '1' } },
          equations: [{ lhs: 'y', rhs: 1.0 }],
          subsystems: {
            Child: {
              system_kind: 'nonlinear',
              variables: { z: { type: 'unknown', units: '1' } },
              equations: [{ lhs: 'z', rhs: 1.0 }],
              subsystems: {
                GrandChild: {
                  system_kind: 'nonlinear',
                  variables: {
                    t: { type: 'parameter', units: 'K', default: 288 },
                    w: { type: 'unknown', units: '1' },
                  },
                  equations: [{ lhs: 'w', rhs: 1.0 }],
                },
              },
            },
          },
        },
      },
    })
    expect(reserved(result).map((e) => e.path)).toEqual([
      '/models/Parent/subsystems/Child/subsystems/GrandChild/variables/t',
    ])
  })

  it('leaves spatial coordinate names alone', () => {
    // `x` is a coordinate only in a coordinate position (§11.4);
    // tests/valid/units_dimensional_analysis.esm declares it as a position.
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'coordinate-named-variable' },
      models: {
        M: {
          variables: { x: { type: 'unknown', units: 'm' }, v: { type: 'parameter', units: 'm/s' } },
          equations: [{ lhs: { op: 'D', args: ['x'], wrt: 't' }, rhs: 'v' }],
        },
      },
    })
    expect(reserved(result)).toEqual([])
  })
})

describe('dotted declaration keys (§4.9.1.3)', () => {
  const dotted = (result: ValidationResult) =>
    result.structural_errors
      .filter((e) => e.code === 'dotted_declaration_key')
      .map((e) => [e.path, e.details])

  const state = { type: 'unknown', units: '1', default: 0 }
  const tendency = (name: string) => ({ lhs: { op: 'D', args: [name], wrt: 't' }, rhs: 0 })

  it('reports every walked key, at any subsystem depth, despite the schema failure', () => {
    const result = validate({
      esm: '2.6.0',
      metadata: { name: 'dotted' },
      models: {
        'A.B': { variables: { c: state }, equations: [tendency('c')] },
        M: {
          variables: { 'x.y': state },
          equations: [tendency('x.y')],
          subsystems: {
            'S.T': { variables: { a: state }, equations: [tendency('a')] },
            S: {
              variables: { 'a.b': state },
              equations: [tendency('a.b')],
              subsystems: { U: { variables: { 'p.q': state }, equations: [] } },
            },
          },
        },
      },
      reaction_systems: {
        R: {
          species: { 'x.y': { units: 'mol/mol', default: 0 } },
          parameters: { 'k.1': { units: '1', default: 1 } },
          reactions: [],
        },
      },
    })
    expect(result.is_valid).toBe(false)
    expect(result.schema_errors.length).toBeGreaterThan(0)
    expect(dotted(result)).toEqual([
      ['/models/A.B', { name: 'A.B' }],
      ['/models/M/variables/x.y', { name: 'x.y' }],
      ['/models/M/subsystems/S.T', { name: 'S.T' }],
      ['/models/M/subsystems/S/variables/a.b', { name: 'a.b' }],
      ['/models/M/subsystems/S/subsystems/U/variables/p.q', { name: 'p.q' }],
      ['/reaction_systems/R/species/x.y', { name: 'x.y' }],
      ['/reaction_systems/R/parameters/k.1', { name: 'k.1' }],
    ])
  })

  it('covers coupling roles and leaves index sets alone', () => {
    const roles = validate({
      esm: '2.6.0',
      metadata: { name: 'dotted-role' },
      coupling_roles: { 'a.b': {} },
      coupling: [],
    })
    expect(dotted(roles)).toEqual([['/coupling_roles/a.b', { name: 'a.b' }]])

    const indexSets = validate({
      esm: '2.6.0',
      metadata: { name: 'dotted-index-set' },
      index_sets: { 'coarse.x': { kind: 'interval', size: 2 } },
      models: { M: { variables: { u: state }, equations: [tendency('u')] } },
    })
    expect(dotted(indexSets)).toEqual([])
  })

  it.each(['dotted_declaration_key_model.esm', 'dotted_declaration_key_variable.esm'])(
    'reports the pinned finding for tests/invalid/%s',
    (name) => {
      const result = validateText(readFixture(`invalid/${name}`))
      const [path, key] = name.endsWith('model.esm')
        ? ['/models/A.B', 'A.B']
        : ['/models/M/variables/x.y', 'x.y']
      expect(dotted(result)).toEqual([[path, { name: key }]])
      expect(() => loadString(readFixture(`invalid/${name}`))).toThrow(
        expect.objectContaining({
          code: 'dotted_declaration_key',
          details: { name: key, pointer: path },
        }),
      )
    },
  )
})

describe('a model and a reaction system sharing a key (§4.9.1.4)', () => {
  const duplicate = (result: ValidationResult) =>
    result.structural_errors
      .filter((e) => e.code === 'duplicate_component_key')
      .map((e) => [e.path, e.details])

  it('reports the pinned finding for tests/invalid/duplicate_component_key.esm', () => {
    const result = validateText(readFixture('invalid/duplicate_component_key.esm'))
    expect(result.is_valid).toBe(false)
    expect(duplicate(result)).toEqual([['/reaction_systems/X', { name: 'X' }]])
    expect(result.schema_errors).toEqual([])
    expect(result.structural_errors).toHaveLength(1)
    expect(() => loadString(readFixture('invalid/duplicate_component_key.esm'))).toThrow(
      expect.objectContaining({
        code: 'duplicate_component_key',
        details: { name: 'X', pointer: '/reaction_systems/X' },
      }),
    )
  })

  it('reports every shared key and nothing for distinct keys', () => {
    const state = { type: 'unknown', units: '1', default: 0 }
    const model = {
      variables: { u: state },
      equations: [{ lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 }],
    }
    const rs = { species: { c: { units: 'mol/mol', default: 0 } }, reactions: [] }
    const shared = validate({
      esm: '2.6.0',
      metadata: { name: 'shared' },
      models: { 'a~b': model, Y: model, Z: model },
      reaction_systems: { Z: rs, 'a~b': rs, W: rs },
    })
    expect(duplicate(shared)).toEqual([
      ['/reaction_systems/Z', { name: 'Z' }],
      ['/reaction_systems/a~0b', { name: 'a~b' }],
    ])
    const distinct = validate({
      esm: '2.6.0',
      metadata: { name: 'distinct' },
      models: { Y: model },
      reaction_systems: { W: rs },
    })
    expect(duplicate(distinct)).toEqual([])
  })
})

describe('empty declaration keys and a dotted independent variable (§4.9.1.5, §4.9.1.6)', () => {
  const findings = (result: ValidationResult, code: string) =>
    result.structural_errors.filter((e) => e.code === code).map((e) => [e.path, e.details])
  const state = { type: 'unknown', units: '1', default: 0 }
  const tendency = (name: string) => ({ lhs: { op: 'D', args: [name], wrt: 't' }, rhs: 0 })

  it.each([
    ['empty_declaration_key', 'empty_declaration_key.esm', '/models/', ''],
    [
      'dotted_independent_variable',
      'dotted_independent_variable.esm',
      '/domain/independent_variable',
      'A.x',
    ],
  ])('reports and refuses %s (tests/invalid/%s)', (code, file, path, name) => {
    const text = readFixture(`invalid/${file}`)
    const result = validateText(text)
    expect(result.is_valid).toBe(false)
    expect(findings(result, code)).toEqual([[path, { name }]])
    // The schema refuses the same value; the structural code is what surfaces.
    expect(() => loadString(text)).toThrow(
      expect.objectContaining({ code, details: { name, pointer: path } }),
    )
  })

  it('walks every declaration map at any depth for an empty key, alongside dotted ones', () => {
    const result = validate({
      esm: '2.6.0',
      metadata: { name: 'empty' },
      models: {
        M: {
          variables: { '': state, 'a.b': state },
          equations: [],
          subsystems: {
            S: {
              variables: { u: state },
              equations: [],
              subsystems: { '': { variables: {}, equations: [] } },
            },
          },
        },
      },
      reaction_systems: { R: { species: { '': { units: 'mol/mol', default: 0 } }, reactions: [] } },
      coupling_roles: { '': {} },
    })
    expect(findings(result, 'empty_declaration_key')).toEqual([
      ['/models/M/variables/', { name: '' }],
      ['/models/M/subsystems/S/subsystems/', { name: '' }],
      ['/reaction_systems/R/species/', { name: '' }],
      ['/coupling_roles/', { name: '' }],
    ])
    expect(findings(result, 'dotted_declaration_key')).toEqual([
      ['/models/M/variables/a.b', { name: 'a.b' }],
    ])
  })

  it('accepts an undotted independent variable', () => {
    const result = validate({
      esm: '2.6.0',
      metadata: { name: 'tau' },
      domain: { independent_variable: 'tau' },
      models: {
        M: {
          variables: { u: state },
          equations: [{ ...tendency('u'), lhs: { op: 'D', args: ['u'], wrt: 'tau' } }],
        },
      },
    })
    expect(findings(result, 'dotted_independent_variable')).toEqual([])
  })
})

describe('references inside a component (§4.6, Q-132)', () => {
  const unresolved = (result: ValidationResult) =>
    result.structural_errors
      .filter((e) => e.code === 'unresolved_scoped_ref')
      .map((e) => [e.path, e.message])
  const parameter = (value: number) => ({ type: 'parameter', units: '1', default: value })
  const doc = (subVariables: Record<string, unknown>, rhs: string) => ({
    esm: '2.6.0',
    metadata: { name: 'local-head' },
    models: {
      A: {
        variables: { y: { type: 'unknown', units: '1', default: 0 } },
        equations: [{ lhs: { op: 'D', args: ['y'], wrt: 't' }, rhs }],
        subsystems: { B: { variables: subVariables, equations: [] } },
      },
      B: { variables: { k: parameter(3) }, equations: [] },
    },
  })

  it('reports the pinned finding for tests/invalid/scoped_ref_local_head_no_fallback.esm', () => {
    const result = validateText(readFixture('invalid/scoped_ref_local_head_no_fallback.esm'))
    expect(result.is_valid).toBe(false)
    expect(unresolved(result)).toEqual([
      [
        '/models/A/equations/0/rhs',
        "Scoped reference 'B.k' cannot be resolved: 'B' is a subsystem of 'A', which declares no 'k'",
      ],
    ])
  })

  it('resolves a local head below the component, and any other head from the top level', () => {
    // The local subsystem declares `k`: `B.k` is `A.B.k`.
    expect(unresolved(validate(doc({ k: parameter(2) }, 'B.k')))).toEqual([])
    // `C` is not a subsystem key of `A`, so `C.k` walks from the top level.
    const topLevel = doc({ m: parameter(2) }, 'C.k') as { models: Record<string, unknown> }
    topLevel.models.C = { variables: { k: parameter(1) }, equations: [] }
    expect(unresolved(validate(topLevel))).toEqual([])
  })
})

describe('equation balance per top-level model (§4.9.4, Q-134)', () => {
  const balance = (result: ValidationResult) =>
    result.structural_errors
      .filter((e) => e.code === 'equation_count_mismatch')
      .map((e) => [e.path, e.details])
  const state = { type: 'unknown', units: '1', default: 0 }
  const D = (name: string, rhs: unknown = 0) => ({ lhs: { op: 'D', args: [name], wrt: 't' }, rhs })

  it('counts inline subsystems with their top-level model', () => {
    // The parent writes the subsystem's equation: balanced only together.
    const together = validate({
      esm: '2.6.0',
      metadata: { name: 'parent-writes-sub' },
      models: {
        M: {
          variables: { y: state },
          equations: [D('y'), D('Sub.x')],
          subsystems: { Sub: { variables: { x: state }, equations: [] } },
        },
      },
    })
    expect(balance(together)).toEqual([])

    const short = validate({
      esm: '2.6.0',
      metadata: { name: 'sub-short' },
      models: {
        M: {
          variables: { y: state },
          equations: [D('y')],
          subsystems: {
            Sub: {
              variables: { x: state },
              equations: [],
              subsystems: { Deep: { variables: { z: state }, equations: [D('z')] } },
            },
          },
        },
      },
    })
    expect(balance(short)).toEqual([
      [
        '/models/M',
        { unknowns: ['Sub.Deep.z', 'Sub.x', 'y'], equations: 2, missing_equations_for: ['Sub.x'] },
      ],
    ])
  })

  it('skips a model a coupling entry names by its first segment, and only that model', () => {
    const result = validate({
      esm: '2.6.0',
      metadata: { name: 'coupled-sub' },
      models: {
        M: {
          variables: { y: state },
          equations: [],
          subsystems: { Sub: { variables: { x: state }, equations: [D('x')] } },
        },
        N: { variables: { u: state }, equations: [D('u')] },
        Lone: { variables: { v: state }, equations: [] },
      },
      coupling: [{ type: 'operator_compose', systems: ['M.Sub', 'N'] }],
    })
    expect(balance(result)).toEqual([
      ['/models/Lone', { unknowns: ['v'], equations: 0, missing_equations_for: ['v'] }],
    ])
  })

  it('skips an operator model, whose equations mention _var', () => {
    const result = validate({
      esm: '2.6.0',
      metadata: { name: 'operator' },
      models: {
        Op: {
          variables: { k: { type: 'parameter', units: '1/s', default: 1 } },
          equations: [D('_var', { op: '*', args: ['k', '_var'] })],
        },
      },
    })
    expect(balance(result)).toEqual([])
  })

  it('counts the equations writing one arrayed unknown as one (Q-149)', () => {
    const Di = (target: string, k: number) => ({
      lhs: { op: 'D', args: [{ op: 'index', args: [target, k] }], wrt: 't' },
      rhs: 0,
    })
    const stencil = {
      lhs: {
        op: 'faq',
        args: [],
        output_idx: ['i'],
        ranges: { i: [1, 8] },
        expr: {
          op: 'D',
          args: [{ op: 'index', args: ['u', { op: '+', args: ['i', 1] }] }],
          wrt: 't',
        },
      },
      rhs: { op: 'faq', args: [], output_idx: ['i'], ranges: { i: [1, 8] }, expr: 0 },
    }
    const file = (variables: Record<string, unknown>, equations: unknown[]) =>
      validate({
        esm: '2.6.0',
        metadata: { name: 'regions' },
        index_sets: { x: { kind: 'interval', size: 10 } },
        models: { M: { variables, equations } },
      })
    // Shaped: the stencil and two ends are one equation for one unknown. The
    // cover itself is not checked here: an extra end (u[9]) still counts once.
    const u = { ...state, shape: ['x'] }
    expect(balance(file({ u }, [stencil, Di('u', 1), Di('u', 10)]))).toEqual([])
    expect(balance(file({ u }, [stencil, Di('u', 1), Di('u', 9), Di('u', 10)]))).toEqual([])
    // Unshaped but written element by element: arrayed all the same.
    expect(balance(file({ u: state }, [stencil, Di('u', 1), Di('u', 10)]))).toEqual([])
    // A scalar unknown beside it still needs its own equation.
    expect(balance(file({ u, v: state }, [stencil, Di('u', 1), Di('u', 10)]))).toEqual([
      ['/models/M', { unknowns: ['u', 'v'], equations: 1, missing_equations_for: ['v'] }],
    ])
    // Two whole-variable equations for a SHAPED unknown also count once at
    // validate; flatten refuses their overlap.
    expect(balance(file({ u }, [D('u'), D('u')]))).toEqual([])
  })

  it('validates every tests/fixtures/faq document without a count mismatch', () => {
    const dir = join(REPO_ROOT, 'tests', 'fixtures', 'faq')
    for (const name of readdirSync(dir).filter((f) => f.endsWith('.esm'))) {
      const result = validate(loadFixture('fixtures', 'faq', name))
      expect([name, balance(result)]).toEqual([name, []])
    }
  })
})

describe('references one level down (esm-spec §4.6)', () => {
  it.each([
    [
      'undefined_variable_in_subsystem.esm',
      'undefined_variable',
      { variable: 'zzz', equation_index: 0 },
    ],
    [
      'scoped_ref_local_head_no_fallback_nested.esm',
      'unresolved_scoped_ref',
      { variable: 'B.k', equation_index: 0 },
    ],
  ])('%s is reported at the subsystem equation', (file, code, details) => {
    const result = validate(loadFixture('invalid', file))
    expect(result.structural_errors.map((e) => [e.code, e.path, e.details])).toEqual([
      [code, '/models/A/subsystems/S/equations/0/rhs', details],
    ])
  })
})

describe('coordinate symbols in initialization equations (§4.9.1 clause iii)', () => {
  const file = (equations: unknown[], patch: Record<string, unknown> = {}) => ({
    esm: '2.6.0',
    metadata: { name: 'ic-coordinates' },
    models: {
      M: {
        variables: { u: { type: 'unknown', units: '1' } },
        equations: [{ lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 }, ...equations],
        ...patch,
      },
    },
  })
  const ic = { op: 'ic', args: ['u'] }

  it('reads a conventional coordinate name as a coordinate in any equation mentioning ic', () => {
    for (const equation of [
      { lhs: ic, rhs: { op: '*', args: [2, 'lon'] } },
      { lhs: { op: '*', args: [ic, 2] }, rhs: { op: '*', args: [2, 'lon'] } },
      { lhs: { op: '+', args: [ic, 'lon'] }, rhs: 0 },
    ]) {
      expect(validate(file([equation])).structural_errors).toEqual([])
    }
  })

  it('reads it so in the deprecated initialization_equations block too', () => {
    const result = validate(
      file([], { initialization_equations: [{ lhs: 'u', rhs: { op: '*', args: [2, 'lon'] } }] }),
    )
    expect(result.structural_errors).toEqual([])
  })

  it('still refuses it outside an initialization equation, and any other undeclared name', () => {
    const other = validate(file([{ lhs: ic, rhs: { op: '*', args: [2, 'nope'] } }]))
    expect(other.structural_errors.map((e) => [e.code, e.path])).toEqual([
      ['undefined_variable', '/models/M/equations/1/rhs'],
    ])
    const outside = validate(
      file([], {
        variables: { u: { type: 'unknown', units: '1' }, w: { type: 'unknown', units: '1' } },
        equations: [
          { lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 },
          { lhs: 'w', rhs: { op: '*', args: [2, 'lon'] } },
        ],
      }),
    )
    expect(outside.structural_errors.map((e) => [e.code, e.path])).toEqual([
      ['undefined_variable', '/models/M/equations/1/rhs'],
    ])
    const scoped = validate(file([{ lhs: ic, rhs: { op: '*', args: [2, 'Other.lon'] } }]))
    expect(scoped.structural_errors.map((e) => e.code)).toEqual(['unresolved_scoped_ref'])
  })

  it('validates tests/valid/initial_conditions/coordinate_in_initialization_equation.esm', () => {
    const result = validateText(
      readFixture('valid/initial_conditions/coordinate_in_initialization_equation.esm'),
    )
    expect(result.is_valid).toBe(true)
  })
})

/**
 * (h) Reference integrity applies to EVERY expression-bearing field, not just
 * `equations`.
 *
 * This was a silent false NEGATIVE: an undefined name in an observed variable's
 * `expression` (or a guess, an event condition, an affect RHS, ...) was simply
 * invisible. Each case below follows the same three-way discipline: a DEFINED
 * name in the sidecar validates, an UNDEFINED name in that SAME sidecar errors,
 * and the error pointer names the sidecar field.
 */
describe('(h) reference integrity covers every expression-bearing field', () => {
  /** Build a one-model file, applying `patch` to the model. */
  const fileWith = (patch: Record<string, unknown>) => ({
    esm: '1.0.0',
    metadata: { name: 'sidecars' },
    models: {
      M: {
        variables: {
          u: { type: 'unknown', units: '1' },
          k: { type: 'parameter', units: '1', default: 1 },
        },
        equations: [{ lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 }],
        ...patch,
      },
    },
  })

  const undefinedIn = (file: object) =>
    validate(file).structural_errors.filter((e) => e.code === 'undefined_variable')

  // Each case: [label, a patch using the DEFINED name `k`, the same patch using
  // an UNDEFINED name, the JSON Pointer the error must carry].
  const cases: Array<[string, Record<string, unknown>, Record<string, unknown>, string]> = [
    [
      // 0.x wrote an observed variable's defining expression as a SIDECAR
      // (`variables.obs.expression`) and that pointer is what this case pinned.
      // From 1.0.0 an unknown's behaviour is stated by the model's `equations`
      // and nowhere else, so the same defect now lives at an equation RHS — the
      // case is kept (the name still has to resolve) with the pointer that
      // position now carries. Note the extra equation: `obs` is a third unknown
      // and would otherwise unbalance the model.
      'an observed unknown`s defining equation',
      {
        variables: {
          u: { type: 'unknown', units: '1' },
          k: { type: 'parameter', units: '1', default: 1 },
          obs: { type: 'unknown', units: '1' },
        },
        equations: [
          { lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 },
          { lhs: 'obs', rhs: { op: '*', args: [2, 'k'] } },
        ],
      },
      {
        variables: {
          u: { type: 'unknown', units: '1' },
          k: { type: 'parameter', units: '1', default: 1 },
          obs: { type: 'unknown', units: '1' },
        },
        equations: [
          { lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 },
          { lhs: 'obs', rhs: { op: '*', args: [2, 'nope'] } },
        ],
      },
      '/models/M/equations/1/rhs',
    ],
    [
      'a solver guess',
      { guesses: { u: { op: '*', args: [2, 'k'] } } },
      { guesses: { u: { op: '*', args: [2, 'nope'] } } },
      '/models/M/guesses/u',
    ],
    [
      // The deprecated block is read as an `ic` equation appended to
      // `equations` (esm 2.5.0, esm-spec §11.4.4), so the finding names it there.
      'an initialization equation',
      { initialization_equations: [{ lhs: 'u', rhs: { op: '*', args: [2, 'k'] } }] },
      { initialization_equations: [{ lhs: 'u', rhs: { op: '*', args: [2, 'nope'] } }] },
      '/models/M/equations/1/rhs',
    ],
    [
      'a continuous-event condition',
      {
        continuous_events: [
          {
            name: 'e',
            conditions: [{ op: '-', args: ['u', 'k'] }],
            affects: [{ lhs: 'u', rhs: 0 }],
          },
        ],
      },
      {
        continuous_events: [
          {
            name: 'e',
            conditions: [{ op: '-', args: ['u', 'nope'] }],
            affects: [{ lhs: 'u', rhs: 0 }],
          },
        ],
      },
      '/models/M/continuous_events/0/conditions/0',
    ],
    [
      'a continuous-event affect RHS',
      {
        continuous_events: [
          {
            name: 'e',
            conditions: [{ op: '-', args: ['u', 1] }],
            affects: [{ lhs: 'u', rhs: { op: '*', args: [2, 'k'] } }],
          },
        ],
      },
      {
        continuous_events: [
          {
            name: 'e',
            conditions: [{ op: '-', args: ['u', 1] }],
            affects: [{ lhs: 'u', rhs: { op: '*', args: [2, 'nope'] } }],
          },
        ],
      },
      '/models/M/continuous_events/0/affects/0/rhs',
    ],
    [
      'a discrete-event condition trigger',
      {
        discrete_events: [
          {
            name: 'e',
            trigger: { type: 'condition', expression: { op: '>', args: ['u', 'k'] } },
            affects: [{ lhs: 'u', rhs: 0 }],
          },
        ],
      },
      {
        discrete_events: [
          {
            name: 'e',
            trigger: { type: 'condition', expression: { op: '>', args: ['u', 'nope'] } },
            affects: [{ lhs: 'u', rhs: 0 }],
          },
        ],
      },
      '/models/M/discrete_events/0/trigger/expression',
    ],
    [
      'a discrete-event affect RHS',
      {
        discrete_events: [
          {
            name: 'e',
            trigger: { type: 'periodic', interval: 1 },
            affects: [{ lhs: 'u', rhs: { op: '*', args: [2, 'k'] } }],
          },
        ],
      },
      {
        discrete_events: [
          {
            name: 'e',
            trigger: { type: 'periodic', interval: 1 },
            affects: [{ lhs: 'u', rhs: { op: '*', args: [2, 'nope'] } }],
          },
        ],
      },
      '/models/M/discrete_events/0/affects/0/rhs',
    ],
  ]

  it.each(cases)('checks %s', (_label, definedPatch, undefinedPatch, pointer) => {
    // A DEFINED name in the sidecar validates.
    expect(undefinedIn(fileWith(definedPatch))).toEqual([])

    // An UNDEFINED name in the SAME sidecar is reported...
    const errors = undefinedIn(fileWith(undefinedPatch))
    expect(errors).toHaveLength(1)
    expect((errors[0].details as { variable: string }).variable).toBe('nope')
    // ...and the pointer names the sidecar field, not just the model.
    expect(errors[0].path).toBe(pointer)
  })

  it('binds an `integral`s integration variable, and still flags its free bounds', () => {
    // `integral.var` is a BINDER (schema: "the name of the spatial dimension
    // being integrated over"), in scope in the integrand AND the bounds — the
    // cumulative form writes `upper: "<var>"`. Its `lower`, however, is an
    // ordinary expression: a free name there is a real reference.
    // `cumu` is an observed UNKNOWN: 1.0.0 states it with a bare-string equation
    // LHS rather than a `variables.cumu.expression` sidecar, so the integral now
    // sits at an equation RHS and the model needs the matching second equation.
    const bound = validate(
      fileWith({
        variables: {
          u: { type: 'unknown', units: '1' },
          xmin: { type: 'parameter', units: '1', default: 0 },
          cumu: { type: 'unknown', units: '1' },
        },
        equations: [
          { lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 },
          {
            lhs: 'cumu',
            rhs: { op: 'integral', args: ['u'], var: 's', lower: 'xmin', upper: 's' },
          },
        ],
      }),
    )
    // `s` is bound by `var` — not an undefined variable, and NOT excused by any
    // x/y/z allowlist.
    expect(bound.structural_errors.filter((e) => e.code === 'undefined_variable')).toEqual([])

    // The same integral with an UNDECLARED lower bound is reported.
    const freeBound = undefinedIn(
      fileWith({
        variables: {
          u: { type: 'unknown', units: '1' },
          cumu: { type: 'unknown', units: '1' },
        },
        equations: [
          { lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 },
          {
            lhs: 'cumu',
            rhs: { op: 'integral', args: ['u'], var: 's', lower: 'nope', upper: 's' },
          },
        ],
      }),
    )
    expect(freeBound).toHaveLength(1)
    expect((freeBound[0].details as { variable: string }).variable).toBe('nope')
  })

  it('resolves a reference to the ENCLOSING component`s own mounted subsystem', () => {
    // spec §4.6: a model that mounts subsystem `Calendar` names its variables
    // `Calendar.x`. Resolving only from the FILE ROOT found no top-level
    // `Calendar` and reported the valid lib_*_subsystem_inclusion fixtures as
    // unresolved scoped refs.
    // `w` and the subsystem's `seconds_since_midnight` are observed UNKNOWNS:
    // each is stated by a bare-LHS equation rather than by a `variables.*
    // .expression` sidecar, so both components carry one equation per unknown.
    const ownSubsystemFile = (reference: string) => ({
      esm: '1.0.0',
      metadata: { name: 'own-subsystem' },
      models: {
        Diurnal: {
          variables: {
            u: { type: 'unknown', units: '1' },
            w: { type: 'unknown', units: '1' },
          },
          equations: [
            { lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 },
            { lhs: 'w', rhs: { op: '*', args: [2, reference] } },
          ],
          subsystems: {
            Calendar: {
              variables: {
                seconds_since_midnight: { type: 'unknown', units: 's' },
              },
              equations: [{ lhs: 'seconds_since_midnight', rhs: 0 }],
            },
          },
        },
      },
    })

    const result = validate(ownSubsystemFile('Calendar.seconds_since_midnight'))
    expect(result.structural_errors.filter((e) => e.code === 'unresolved_scoped_ref')).toEqual([])

    // A name the mounted subsystem does NOT declare is still unresolved.
    const bad = validate(ownSubsystemFile('Calendar.nope'))
    expect(bad.structural_errors.some((e) => e.code === 'unresolved_scoped_ref')).toBe(true)
  })
})

/**
 * ANTI-VACUITY GUARD for the observed-variable dimensional check.
 *
 * The units discriminator fixture (`tests/valid/units_registry_grammar.esm`)
 * asserts a registry/grammar contract through 14 OBSERVED variables whose
 * declared units must equal the dimension their expression computes. Such a
 * fixture is only worth anything if the checker actually COMPARES the two: a
 * binding that never performs that comparison reports `is_valid: true` while
 * checking nothing at all, and the fixture then manufactures confidence instead
 * of catching regressions. (That is exactly the "tests that assert nothing"
 * disease the audit was about.)
 *
 * So this pins the comparison itself, in both directions — corrupt the
 * DECLARATION, and corrupt the EXPRESSION, and both must be rejected. If the
 * declared-vs-computed check is ever lost, these fail loudly rather than the
 * fixture silently going vacuous.
 */
describe('observed unknowns: declared units are compared against the computed dimension', () => {
  // An observed unknown is one whose defining equation has a BARE-STRING LHS
  // (§6.3.1) — 1.0.0's spelling of what 0.x declared as `type: "observed"` with
  // an `expression` sidecar. The comparison being guarded is unchanged: the
  // variable's declared `units` against the dimension its defining RHS computes.
  const model = (units: string, rhs: unknown) => ({
    esm: '1.0.0',
    metadata: { name: 'nonvacuous' },
    models: {
      M: {
        variables: {
          u: { type: 'unknown', units: 'm/s' },
          T: { type: 'parameter', units: 'K', default: 300 },
          obs: { type: 'unknown', units },
        },
        equations: [
          { lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 },
          { lhs: 'obs', rhs },
        ],
      },
    },
  })
  const inconsistencies = (file: object) =>
    validate(file).structural_errors.filter((e) => e.code === 'unit_inconsistency')

  it('accepts an observed unknown whose declaration MATCHES its defining equation', () => {
    expect(inconsistencies(model('m/s', 'u'))).toEqual([])
  })

  // A mismatch is now reported TWICE, from two independent checks that both
  // bite: the equation's own two sides no longer agree (`/models/M/equations/1`)
  // AND the declared-vs-computed comparison fails at the variable
  // (`/models/M/variables/obs`). The second is the one this guard exists for —
  // the first would still fire from a plain algebraic equation — so both paths
  // are pinned rather than just a count.
  const paths = (errors: ReturnType<typeof inconsistencies>) => errors.map((e) => e.path).sort()

  it('rejects a corrupted DECLARATION (declared unit no longer matches the expression)', () => {
    expect(paths(inconsistencies(model('kg', 'u')))).toEqual([
      '/models/M/equations/1',
      '/models/M/variables/obs',
    ])
  })

  it('rejects a corrupted EXPRESSION (expression no longer computes the declared unit)', () => {
    // `u * T` is m·K/s, not m/s.
    expect(paths(inconsistencies(model('m/s', { op: '*', args: ['u', 'T'] })))).toEqual([
      '/models/M/equations/1',
      '/models/M/variables/obs',
    ])
  })
})

/**
 * (h) sites 8-11 — the expression positions that live OUTSIDE a model's
 * `variables`/`equations`: an inline test assertion's `reference`, a data
 * loader's `unit_conversion`, and the two coupling expression slots.
 */
describe('(h) reference integrity covers the non-model expression sites', () => {
  it('rejects an assertion with two targets even when it has a reduction', () => {
    const doc = {
      esm: '2.0.0',
      metadata: { name: 'mixed_assertion_targets' },
      models: {
        M: {
          variables: { x: { type: 'unknown' } },
          equations: [{ lhs: 'x', rhs: 1 }],
          tests: [
            {
              id: 'mixed',
              time_span: { start: 0, end: 1 },
              assertions: [{ variable: 'x', expression: 1, reduce: 'mean', time: 0, expected: 1 }],
            },
          ],
        },
      },
    }
    expect(validateText(JSON.stringify(doc)).schema_errors.length).toBeGreaterThan(0)
  })

  it('reports a dimensional inconsistency inside a reaction rate', () => {
    const result = validateText(
      readFixture('invalid', 'units_reaction_rate_expression_mismatch.esm'),
    )
    expect(result.schema_errors).toEqual([])
    expect(result.structural_errors.map(({ code, path }) => [code, path])).toEqual([
      ['unit_inconsistency', '/reaction_systems/M/reactions/0'],
    ])
  })

  it('checks a test assertion reference (site 8)', () => {
    const withTests = (reference: unknown) => ({
      esm: '1.0.0',
      metadata: { name: 'assertion-ref' },
      models: {
        TestModel: {
          variables: {
            y: { type: 'unknown', units: '1' },
            k: { type: 'parameter', units: '1/s', default: 1 },
          },
          equations: [{ lhs: { op: 'D', args: ['y'], wrt: 't' }, rhs: 0 }],
          tests: [
            {
              id: 't0',
              time_span: { start: 0, end: 1 },
              assertions: [{ variable: 'y', time: 1, expected: 0, reference }],
            },
          ],
        },
      },
    })
    expect(
      validate(withTests({ op: '*', args: ['k', 'y'] })).structural_errors.filter(
        (e) => e.code === 'undefined_variable',
      ),
    ).toEqual([])

    const errors = validate(
      withTests({ op: '*', args: ['k', 'undefined_xyz'] }),
    ).structural_errors.filter((e) => e.code === 'undefined_variable')
    expect(errors).toHaveLength(1)
    expect(errors[0].path).toBe('/models/TestModel/tests/0/assertions/0/reference')
  })

  it('checks a data-source binding unit_conversion (site 9)', () => {
    // In 0.x `unit_conversion` hung off a data LOADER variable
    // (`/data_loaders/L/variables/v/unit_conversion`). From 1.0.0 the source
    // exposes no variables at all: the CONSUMING parameter binds a
    // `file_variable` through `update.from` and owns both the units and the
    // conversion. Same expression position, new home — and the check must
    // follow it there, or every conversion in the format goes unchecked again.
    const withConversion = (unit_conversion: unknown) => ({
      esm: '1.0.0',
      metadata: { name: 'unit-conv' },
      models: {
        TestModel: {
          variables: {
            y: { type: 'unknown', units: '1' },
            k: { type: 'parameter', units: '1', default: 1 },
            v: {
              type: 'parameter',
              units: '1',
              // An explicit empty shape declares a scalar buffer (a `data`
              // update may also omit `shape`, esm-libraries-spec §4.7.3).
              shape: [],
              update: {
                kind: 'data',
                source: 'L',
                from: { file_variable: 'v', unit_conversion },
              },
            },
          },
          equations: [{ lhs: { op: 'D', args: ['y'], wrt: 't' }, rhs: 0 }],
        },
      },
      data_sources: {
        L: { kind: 'grid', source: { url_template: 'file:///d.nc' } },
      },
    })
    // A plain numeric factor carries no references.
    expect(validate(withConversion(2.5)).structural_errors).toEqual([])
    // A declared name resolves (the conversion may scale by a model's parameter).
    expect(
      validate(withConversion({ op: '*', args: ['k', 2] })).structural_errors.filter(
        (e) => e.code === 'undefined_variable',
      ),
    ).toEqual([])

    const errors = validate(
      withConversion({ op: '*', args: ['k', 'undefined_xyz'] }),
    ).structural_errors.filter((e) => e.code === 'undefined_variable')
    expect(errors).toHaveLength(1)
    expect(errors[0].path).toBe('/models/TestModel/variables/v/update/from/unit_conversion')
  })

  it('checks the two coupling expression slots (sites 10 & 11)', () => {
    const base = {
      esm: '1.0.0',
      metadata: { name: 'coupling-expr' },
      models: {
        TestModel: {
          variables: { y: { type: 'unknown', units: '1' } },
          equations: [{ lhs: { op: 'D', args: ['y'], wrt: 't' }, rhs: 0 }],
        },
        Other: {
          variables: {
            w: { type: 'unknown', units: '1' },
            p: { type: 'parameter', units: '1', default: 1 },
          },
          equations: [{ lhs: { op: 'D', args: ['w'], wrt: 't' }, rhs: 0 }],
        },
      },
    }
    const scopedRefs = (file: object) =>
      validate(file).structural_errors.filter((e) => e.code === 'unresolved_scoped_ref')

    // Site 11 — variable_map Expression transform.
    const vmap = (transform: unknown) => ({
      ...base,
      coupling: [{ type: 'variable_map', from: 'TestModel.y', to: 'Other.p', transform }],
    })
    expect(scopedRefs(vmap({ op: '*', args: ['TestModel.y', 2] }))).toEqual([])
    const t = scopedRefs(vmap({ op: '*', args: ['TestModel.y', 'TestModel.undefined_xyz'] }))
    expect(t).toHaveLength(1)
    expect(t[0].path).toBe('/coupling/0/transform')
    // esm-spec §10.4: the independent variable is exempt; any other bare name
    // in a transform is `undefined_variable` at the transform.
    const transformErrors = (transform: unknown) =>
      validate(vmap(transform)).structural_errors.filter((e) => e.path === '/coupling/0/transform')
    expect(transformErrors({ op: '*', args: ['TestModel.y', { op: 'sin', args: ['t'] }] })).toEqual(
      [],
    )
    const bare = transformErrors({ op: '*', args: ['TestModel.y', 'k'] })
    expect(bare.map((e) => e.code)).toEqual(['undefined_variable'])

    // Site 10 — couple connector equation expression.
    const conn = (expression: unknown) => ({
      ...base,
      coupling: [
        {
          type: 'couple',
          systems: ['TestModel', 'Other'],
          connector: {
            equations: [{ from: 'TestModel.y', to: 'Other.w', transform: 'additive', expression }],
          },
        },
      ],
    })
    expect(scopedRefs(conn({ op: '*', args: ['TestModel.y', 2] }))).toEqual([])
    const c = scopedRefs(conn({ op: '*', args: ['TestModel.y', 'TestModel.undefined_xyz'] }))
    expect(c).toHaveLength(1)
    expect(c[0].path).toBe('/coupling/0/connector/equations/0/expression')
    // esm-spec §10.3: a connector expression follows the §10.4 transform rule.
    const connectorErrors = (expression: unknown) =>
      validate(conn(expression)).structural_errors.filter(
        (e) => e.path === '/coupling/0/connector/equations/0/expression',
      )
    expect(connectorErrors({ op: '*', args: ['TestModel.y', { op: 'sin', args: ['t'] }] })).toEqual(
      [],
    )
    const bareConnector = connectorErrors({ op: '*', args: ['TestModel.y', 'p'] })
    expect(bareConnector.map((e) => [e.code, e.details])).toEqual([
      ['undefined_variable', { variable: 'p' }],
    ])
  })
})

/**
 * (k) The declaration-site set must be COMPLETE, or tightening a false NEGATIVE
 * just trades it for a false POSITIVE.
 */
describe('(k) complete declaration-site set', () => {
  it('credits names a `callback` coupling injects into its target_system', () => {
    // `coupling[i].config.callback_variables[j].name` is a real declaration,
    // made from OUTSIDE the component. Missing it falsely rejected
    // `tests/coupling/callback_examples.esm`.
    const file = (couplingVarName: string) => ({
      esm: '1.0.0',
      metadata: { name: 'callback-decl' },
      models: {
        WeatherModel: {
          variables: { temp: { type: 'unknown', units: 'K' } },
          equations: [
            {
              lhs: { op: 'D', args: ['temp'], wrt: 't' },
              rhs: { op: '+', args: [0, 'external_temperature_forcing'] },
            },
          ],
        },
      },
      coupling: [
        {
          type: 'callback',
          callback_id: 'cb',
          config: {
            target_system: 'WeatherModel',
            callback_variables: [{ name: couplingVarName, units: 'K/s' }],
          },
        },
      ],
    })

    // The callback declares exactly the name the equation uses.
    expect(
      validate(file('external_temperature_forcing')).structural_errors.filter(
        (e) => e.code === 'undefined_variable',
      ),
    ).toEqual([])

    // ...and the check still BITES: a callback declaring some OTHER name leaves
    // `external_temperature_forcing` genuinely undefined.
    const errors = validate(file('something_else')).structural_errors.filter(
      (e) => e.code === 'undefined_variable',
    )
    expect(errors).toHaveLength(1)
    expect((errors[0].details as { variable: string }).variable).toBe(
      'external_temperature_forcing',
    )
  })

  it('emits `details.variable` — not `variable_name` — at the new (h) sites', () => {
    // CONFORMANCE_SPEC row (j): the corpus settled on `variable`.
    const result = validate({
      esm: '1.0.0',
      metadata: { name: 'details-key' },
      models: {
        M: {
          variables: {
            u: { type: 'unknown', units: '1' },
            obs: { type: 'unknown', units: '1' },
          },
          equations: [
            { lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 },
            { lhs: 'obs', rhs: { op: '*', args: [2, 'nope'] } },
          ],
        },
      },
    })
    const error = result.structural_errors.find((e) => e.code === 'undefined_variable')!
    expect(error.details).toHaveProperty('variable', 'nope')
    expect(error.details).not.toHaveProperty('variable_name')
  })
})

describe('an unknown defined as the constant 0 is not "missing" its defining equation', () => {
  // The original bug was a truthiness test: `!variable.expression` is true for
  // the NUMBER ZERO, so an observed variable defined as exactly `0.0` — e.g.
  // `temperature_factor` in `tests/valid/events_cross_system.esm` — was reported
  // as `missing_observed_expr`.
  //
  // 1.0.0 retires that code along with the `expression` sidecar it read: an
  // unknown is DEFINED by an equation, and the discriminating power the code had
  // now lives in `equation_count_mismatch`'s `missing_equations_for`, which names
  // exactly the unknowns nothing defines. The falsy-zero trap is unchanged in
  // kind (an equation whose RHS is `0` still defines its LHS), so the guard is
  // kept, retargeted at the check that replaced it.
  const withRhs = (rhs: unknown) => ({
    esm: '1.0.0',
    metadata: { name: 'falsy-zero' },
    models: {
      M: {
        variables: {
          u: { type: 'unknown', units: '1' },
          obs: { type: 'unknown', units: '1' },
        },
        equations: [
          { lhs: { op: 'D', args: ['u'], wrt: 't' }, rhs: 0 },
          { lhs: 'obs', rhs },
        ],
      },
    },
  })
  const mismatches = (file: object) =>
    validate(file).structural_errors.filter((e) => e.code === 'equation_count_mismatch')

  it('accepts the constant 0 as a defining right-hand side', () => {
    expect(mismatches(withRhs(0))).toEqual([])
    expect(mismatches(withRhs(0.0))).toEqual([])
    expect(validate(withRhs(0)).is_valid).toBe(true)
  })

  it('still reports an unknown that no equation defines', () => {
    // Drop the defining equation entirely: `obs` is now an unknown with nothing
    // to state it, which is the 1.0.0 shape of "an observed variable with no
    // expression" — an equation-balance error that NAMES the offending unknown.
    const file = withRhs(0)
    file.models.M.equations.pop()

    const errors = mismatches(file)
    expect(errors).toHaveLength(1)
    expect(errors[0].path).toBe('/models/M')
    expect(errors[0].message).toBe('Number of equations (1) does not match number of unknowns (2)')
    expect(errors[0].details).toEqual({
      unknowns: ['obs', 'u'],
      equations: 1,
      missing_equations_for: ['obs'],
    })
    expect(validate(file).is_valid).toBe(false)
  })
})

/**
 * F-2 — `validate(data, { basePath })`.
 *
 * `validate()` is contractually I/O-free, which means that WITHOUT a base
 * directory it cannot open a `{ref}` target and therefore cannot tell a MISSING
 * mount from a PRESENT one: both come back `unresolved_subsystem_ref`. Every
 * subsystem-ref and template-import pin in the shared corpus is unsatisfiable
 * under that signature — the harness asserts a `(code, path)` pair the binding
 * has no way to compute.
 *
 * `basePath` closes that hole. It is OPTIONAL, so the old signature keeps its old
 * behaviour exactly.
 */
describe('validate({ basePath }) resolves relative refs and template imports', () => {
  const fixture = (rel: string) => join(REPO_ROOT, rel)
  const codes = (r: ReturnType<typeof validate>) =>
    [...r.schema_errors, ...r.structural_errors].map((e) => `${e.code}@${e.path}`)

  it('validates a subsystem-ref fixture clean WITH a basePath, and reports it unresolved WITHOUT one', () => {
    const path = fixture('tests/valid/lib_solar_subsystem_inclusion.esm')
    const content = readFileSync(path, 'utf-8')

    // WITH: the `{ref}` mount is opened, the component is inlined (its own
    // lib/calendar.esm template import resolving beside it), and the
    // observed expression's `Solar.solar_zenith_angle` now resolves.
    expect(validateText(content, { basePath: dirname(path) }).is_valid).toBe(true)

    // WITHOUT: unchanged legacy behaviour — the mount is honestly reported as
    // unresolved rather than silently passed over.
    const without = validateText(content)
    expect(without.is_valid).toBe(false)
    expect(codes(without)).toContain('unresolved_subsystem_ref@/models/Photolysis/subsystems/Solar')
  })

  it('resolves the §4.7 index-set merge and §9.7 template imports through a basePath', () => {
    for (const rel of [
      'tests/valid/subsystem_index_set_merge.esm',
      'tests/valid/template_import_minimal.esm',
    ]) {
      const path = fixture(rel)
      const result = validateText(readFileSync(path, 'utf-8'), { basePath: dirname(path) })
      expect(result.is_valid, `${rel}: ${codes(result).join(', ')}`).toBe(true)
    }
  })

  it('still REJECTS a ref whose target does not exist, at the offending mount', () => {
    // The point of `basePath` is that a present target and a missing one become
    // distinguishable. This one is genuinely missing, and must stay rejected —
    // with the pinned code, at the pinned path (the mount, not the document root).
    const path = fixture('tests/invalid/subsystem_ref_not_found.esm')
    const result = validateText(readFileSync(path, 'utf-8'), { basePath: dirname(path) })
    expect(result.is_valid).toBe(false)
    expect(codes(result)).toContain(
      'unresolved_subsystem_ref@/models/Atmosphere/subsystems/Missing',
    )
  })

  it('reports an AMBIGUOUS target — a verdict only reachable by opening the file', () => {
    // §4.7 requires a referenced file to hold exactly one top-level component;
    // this target holds three. No I/O-free checker can know that, so without a
    // `basePath` the best available answer is the coarser "unresolved".
    const path = fixture('tests/invalid/subsystem_ref_ambiguous.esm')
    const content = readFileSync(path, 'utf-8')

    expect(codes(validateText(content, { basePath: dirname(path) }))).toContain(
      'ambiguous_subsystem_ref@/models/ClimateModel/subsystems/Atm',
    )
    expect(codes(validateText(content))).toContain(
      'unresolved_subsystem_ref@/models/ClimateModel/subsystems/Atm',
    )
  })
})

describe('validate input type (API_SPEC.md §8 item 13)', () => {
  const doc = {
    esm: '1.0.0',
    metadata: { name: 'x', authors: [] },
    models: { M: { variables: {}, equations: [] } },
  }

  it('validate() takes a TYPED DOCUMENT', () => {
    expect(validate(doc).is_valid).toBe(true)
  })

  it('validate() refuses JSON TEXT by name, pointing at validateText', () => {
    // Callers on the TS type system never reach this; JS callers do.
    expect(() => validate(JSON.stringify(doc) as unknown as object)).toThrow(/validateText/)
  })

  it('validateText() takes JSON text and agrees with validate() on the parsed form', () => {
    const fromText = validateText(JSON.stringify(doc))
    expect(fromText.is_valid).toBe(true)
    expect(fromText).toEqual(validate(doc))
  })

  it('validateText() reports malformed JSON as json_parse_error, not a throw', () => {
    const result = validateText('{ "esm": "1.0.0", ')
    expect(result.is_valid).toBe(false)
    expect(result.schema_errors[0].code).toBe('json_parse_error')
  })
})
