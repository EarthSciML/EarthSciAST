/**
 * File-based conformance corpus for the coupling-library / coupling_import
 * feature (docs/content/rfcs/coupling-libraries-role-binding.md §11; esm-spec
 * §10.9–§10.11). The in-memory counterpart is coupling-imports.test.ts; this
 * suite drives the SAME real TS API (`loadString`, `toJson`, `flatten`,
 * `expandCouplingImports`, `resolveSubsystemRefs`, `validate`, `validateSchema`)
 * over the .esm fixtures under tests/coupling_libraries/, asserting the outcome
 * recorded in that directory's expected_errors.json.
 *
 * Fixture-path resolution mirrors scope-injection.test.ts / conformance.test.ts:
 * the repo-root tests/ dir is three levels up from this file's directory.
 */
import * as fs from 'node:fs'
import * as path from 'node:path'
import { describe, expect, it } from 'vitest'
import { loadDocument, loadPath as loadEsmPath, loadString, validateSchema } from './parse.js'
import { toJson } from './serialize.js'
import { flatten } from './flatten.js'
import { expandCouplingImports } from './coupling-imports.js'
import { resolveSubsystemRefs } from './ref-loading.js'
import { validate } from './validate.js'
import {
  errCode as errCodeShared,
  errCodeAsync as errCodeAsyncShared,
  fixturesDir,
  loadFixtureFile,
} from './test-helpers.js'
import type { CouplingEntry, EsmFile } from './types.js'

const dir = fixturesDir('coupling_libraries')
const cl = (...parts: string[]): string => path.join(dir, ...parts)

const readText = (p: string): string => fs.readFileSync(p, 'utf8')
const readJson = (p: string): Record<string, unknown> => JSON.parse(readText(p))

/** loadString() a fixture with the fixtures directory as basePath. */
const loadPath = (p: string): EsmFile => loadFixtureFile(p)

// This file-corpus suite uses the legacy sentinel contract: 'NO_ERROR' on
// success and `err.code ?? 'NON_CODE_ERROR'` for any throw (never rethrows).
const errCode = (fn: () => unknown): string | null => errCodeShared(fn, { sentinel: true })
const errCodeAsync = (fn: () => Promise<unknown>): Promise<string | null> =>
  errCodeAsyncShared(fn, { sentinel: true })

/** Expand a fixture's coupling_import edges (typed convenience). */
function expandFixture(p: string): CouplingEntry[] {
  const out = expandCouplingImports(loadPath(p), { basePath: dir })
  if (!out) throw new Error(`fixture ${p} has no coupling block`)
  return out
}

type CorpusCase = { driver: string; site?: string; code?: string; unresolved_endpoint?: string }
const manifest = JSON.parse(readText(cl('expected_errors.json'))) as {
  pass: Record<string, CorpusCase>
  fail: Record<string, CorpusCase>
}

describe('shared coupling-library manifest', () => {
  it('covers every fixture exactly once', () => {
    const names = [...Object.keys(manifest.pass), ...Object.keys(manifest.fail)]
    expect(names.sort()).toEqual(
      fs
        .readdirSync(dir)
        .filter((name) => name.endsWith('.esm'))
        .sort(),
    )
  })

  it.each(Object.entries(manifest.pass))('%s succeeds', (name, { driver }) => {
    const file = loadEsmPath(cl(name))
    switch (driver) {
      case 'load':
        break
      case 'validate':
        expect(validate(file).structural_errors).toEqual([])
        break
      case 'flatten':
        flatten(file)
        break
      case 'expand':
        expandCouplingImports(file)
        break
      default:
        throw new Error(`unknown pass driver ${driver}`)
    }
  })

  it.each(Object.entries(manifest.fail))('%s returns its diagnostic', async (name, entry) => {
    const p = cl(name)
    switch (entry.driver) {
      case 'validateSchema':
        expect(validateSchema(readJson(p)).map((e) => e.keyword)).toContain(entry.code)
        break
      case 'load':
        expect(errCode(() => loadEsmPath(p))).toBe(entry.code)
        break
      case 'resolveSubsystemRefs':
        expect(await errCodeAsync(() => resolveSubsystemRefs(loadPath(p), dir))).toBe(entry.code)
        break
      case 'flatten':
      case 'flatten+validate': {
        const file = entry.site === 'library' ? replaceImportReference(name) : loadEsmPath(p)
        expect(errCode(() => flatten(file))).toBe(entry.code)
        if (entry.unresolved_endpoint) {
          expect(() => flatten(file)).toThrow(entry.unresolved_endpoint)
        }
        if (entry.driver === 'flatten+validate') {
          expect(validate(loadEsmPath(p)).structural_errors.map((e) => e.code)).toContain(
            entry.code,
          )
        }
        break
      }
      default:
        throw new Error(`unknown fail driver ${entry.driver}`)
    }
  })
})

function replaceImportReference(name: string): EsmFile {
  const source = readJson(cl('assembly_import.esm'))
  const coupling = source.coupling as Array<{ ref: string }>
  coupling[0].ref = './' + name
  return loadDocument(source, { basePath: dir })
}

/* eslint-disable @typescript-eslint/no-explicit-any */

describe('coupling-library conformance (esm-spec §10.9–§10.11)', () => {
  // --- Library validity ---------------------------------------------------

  it('valid library: schema-valid, loads, and round-trips (§10.9)', () => {
    const p = cl('rothermel_fuel.esm')
    // Regression guard for the §9 root-`anyOf` coupling_roles branch: a bare
    // roles + coupling document passes root-schema validation.
    expect(validateSchema(readJson(p))).toEqual([])
    const loaded = loadPath(p)
    expect((loaded as any).coupling_roles).toBeDefined()
    // toJson() -> loadString() is a fixed point.
    const reloaded = loadString(toJson(loaded), { basePath: dir })
    expect(reloaded).toEqual(loaded)
  })

  // --- Equivalence: import vs. inline flatten identically (§10.10.3) -------

  it('equivalence: an import and the inlined edges flatten to the same system', () => {
    const imported = flatten(loadPath(cl('assembly_import.esm')), { basePath: dir })
    const inline = flatten(loadPath(cl('assembly_inline.esm')))
    expect(imported).toEqual(inline)
    // Sanity anchor: the five expanded variable maps landed. A `param_to_var`
    // PROMOTES its target since 1.0.0 — the parameter is removed rather than
    // recorded in a side table — so the anchor is its absence.
    expect(Object.keys(imported.parameters)).not.toContain('RothermelFireSpread.w0')
    expect(imported.metadata.couplingRules).toHaveLength(5)
  })

  it('equivalence: bare translate endpoints and `_var` pass through expansion untouched (§10.10.2)', () => {
    // O3 is substituted in systems and survives as a bare translate key.
    expect(expandFixture(cl('assembly_bare_translate.esm'))).toEqual([
      {
        type: 'operator_compose',
        systems: ['Chem', 'Dep'],
        translate: { O3: 'ozone', NO2: '_var' },
      },
    ])
    const imported = flatten(loadPath(cl('assembly_bare_translate.esm')), { basePath: dir })
    const inline = flatten(loadPath(cl('assembly_bare_translate_inline.esm')))
    const withoutRules = (f: typeof imported) => ({
      ...f,
      metadata: { ...f.metadata, couplingRules: [] },
    })
    expect(withoutRules(imported)).toEqual(withoutRules(inline))
    expect(validate(loadPath(cl('lib_bare_translate.esm'))).structural_errors).toEqual([])
  })

  // --- Ref resolution base: the importing document, not the cwd (§10.10 -> §4.7)

  it('a relative coupling_import ref resolves against the importing document, not the working directory', () => {
    // vitest runs in this package directory, which holds no rothermel_fuel.esm;
    // before the fix the import resolved there unless the caller passed basePath.
    expect(fs.existsSync(path.join(process.cwd(), 'rothermel_fuel.esm'))).toBe(false)
    const imported = flatten(loadEsmPath(cl('assembly_import.esm')))
    const inline = flatten(loadEsmPath(cl('assembly_inline.esm')))
    expect(imported).toEqual(inline)
    // The document's own base wins over an unrelated option, and the authored
    // ref round-trips verbatim (§10.10.3).
    const loaded = loadEsmPath(cl('assembly_import.esm'))
    expect(() => flatten(loaded, { basePath: path.join('does', 'not', 'exist') })).not.toThrow()
    expect(toJson(loaded)).toContain('"ref": "./rothermel_fuel.esm"')
  })

  it("a document with no base of its own keeps the caller's flatten base", () => {
    // Built in memory, or parsed from text with no basePath: the document has no
    // location, so CouplingImportOptions.basePath stays in charge. All five
    // bindings agree on this, so a caller's base is never silently replaced.
    const text = readText(cl('assembly_import.esm'))
    const doc = readJson(cl('assembly_import.esm'))
    expect(() => flatten(loadString(text), { basePath: dir })).not.toThrow()
    expect(() => flatten(loadDocument(doc), { basePath: dir })).not.toThrow()
    // An explicit base of its own wins, with no option at all.
    expect(() => flatten(loadString(text, { basePath: dir }))).not.toThrow()
    expect(() => flatten(loadDocument(doc, { basePath: dir }))).not.toThrow()
  })

  // --- Multiple instantiation: two binds -> two independent edge sets -----

  it('multiple instantiation: distinct binds expand to two non-interfering edge sets', () => {
    const expanded = expandFixture(cl('assembly_multi.esm'))
    expect(expanded).toHaveLength(10)
    const first = expanded.slice(0, 5) as any[]
    const second = expanded.slice(5) as any[]
    expect(
      first.every(
        (e) => e.from.startsWith('FuelModelLookup.') && e.to.startsWith('RothermelFireSpread.'),
      ),
    ).toBe(true)
    expect(
      second.every(
        (e) => e.from.startsWith('LandfireFuel.') && e.to.startsWith('RothermelStatic.'),
      ),
    ).toBe(true)
  })

  // --- Full surface: every §10.10.2 occurrence site is rewritten ----------

  it('full surface: expansion rewrites every role occurrence, leaving no residual role names', () => {
    const expanded = expandFixture(cl('assembly_full_surface.esm')) as any[]
    // The bind targets (SourceModel/SinkModel) contain neither role name as a
    // substring, so a clean substring check proves no role name survived.
    const json = JSON.stringify(expanded)
    expect(json.includes('Fuel')).toBe(false)
    expect(json.includes('Spread')).toBe(false)
    expect(json.includes('SourceModel')).toBe(true)
    expect(json.includes('SinkModel')).toBe(true)

    // variable_map: from/to and the apply_operator bindings VALUES.
    const vm = expanded.find((e) => e.type === 'variable_map')
    expect(vm.from).toBe('SourceModel.sigma')
    expect(vm.to).toBe('SinkModel.sigma')
    expect(vm.transform.op).toBe('apply_operator')
    expect(vm.transform.bindings.src).toBe('SourceModel.sigma')
    expect(vm.transform.bindings.weights).toBe('SinkModel.w_regrid')

    // couple: systems array + connector equations (from/to/expression).
    const couple = expanded.find((e) => e.type === 'couple')
    expect(couple.systems).toEqual(['SourceModel', 'SinkModel'])
    expect(couple.connector.equations[0].from).toBe('SourceModel.h')
    expect(couple.connector.equations[0].to).toBe('SinkModel.h')
    expect(couple.connector.equations[0].expression.args[0]).toBe('SourceModel.h')

    // operator_compose: translate keys AND values (object form's `.var`).
    const oc = expanded.find((e) => e.type === 'operator_compose')
    expect(Object.keys(oc.translate)).toEqual(['SourceModel.flux'])
    expect(oc.translate['SourceModel.flux'].var).toBe('SinkModel.flux')

    // event: conditions and affects (lhs + rhs). There is no
    // `discrete_parameters` list to rewrite any more -- 1.0.0 removed it along
    // with the event `functional_affect`, parameter mutation having moved onto
    // the parameter's own `update` block.
    const ev = expanded.find((e) => e.type === 'event')
    expect(ev.conditions[0].args[0]).toBe('SourceModel.sigma')
    expect(ev.affects[0].lhs).toBe('SinkModel.r')
    expect(ev.affects[0].rhs.args[0].args[0]).toBe('SinkModel.r')
    expect(ev.discrete_parameters).toBeUndefined()
  })

  // --- Invalid libraries (defect in the library; driven via flatten) ------

  function libHarness(libRef: string, bind: Record<string, string>): EsmFile {
    return {
      esm: '0.8.0',
      metadata: { name: 'harness' },
      models: {
        Fuel: { variables: { x: { type: 'parameter', units: '1', default: 0 } }, equations: [] },
        Spread: { variables: { y: { type: 'parameter', units: '1', default: 0 } }, equations: [] },
      },
      coupling: [{ type: 'coupling_import', ref: libRef, bind }],
    } as unknown as EsmFile
  }

  const libraryCases: Array<[string, string]> = [
    ['lib_declares_models.esm', 'coupling_library_illegal_payload'],
    ['lib_has_callback.esm', 'coupling_library_illegal_payload'],
    ['lib_edge_template_imports.esm', 'coupling_library_illegal_payload'],
    ['lib_unknown_role_edge.esm', 'coupling_edge_unknown_role'],
    ['lib_unused_role.esm', 'coupling_role_unused'],
    ['lib_nested_import.esm', 'coupling_library_nested_import'],
  ]
  it.each(libraryCases)('invalid library %s -> %s', (file, code) => {
    const harness = libHarness(`./${file}`, { Fuel: 'Fuel', Spread: 'Spread' })
    expect(errCode(() => flatten(harness, { basePath: dir }))).toBe(code)
  })

  // esm-spec §10.9 REPLACES §4.6 system resolution for a library validated on
  // its own rather than dropping it, so the role check reaches the library
  // document directly and not only the assembly that imports it.
  it('a well-formed library validates clean standalone (§10.9)', () => {
    expect(validate(loadPath(cl('rothermel_fuel.esm'))).structural_errors).toEqual([])
  })

  it('uses and rewrites a role that occurs only in a FAQ body', () => {
    const fixture = 'lib_role_in_faq_body.esm'
    expect(validate(loadPath(cl(fixture))).structural_errors).toEqual([])

    const harness = libHarness(`./${fixture}`, {
      Source: 'Fuel',
      Target: 'Spread',
      Weights: 'Fuel',
    })
    const expanded = expandCouplingImports(harness, { basePath: dir })
    expect(expanded).toMatchObject([{ transform: { args: ['Fuel.x', { expr: 'Fuel.w' }] } }])
  })

  it('validate() on the library reports the unknown role itself (§10.9)', () => {
    const errors = validate(loadPath(cl('lib_unknown_role_edge.esm'))).structural_errors
    expect(errors.map((e) => e.code)).toEqual(['coupling_edge_unknown_role'])
    expect(errors[0].message).toContain('"Ghost"')
  })

  it('validating a root library reports a declared role used by no edge', () => {
    const { structural_errors } = validate(loadPath(cl('lib_unused_role.esm')))
    expect(structural_errors.map(({ code, path }) => [code, path])).toEqual([
      ['coupling_role_unused', '/coupling_roles/Extra'],
    ])
  })

  it.each(['lib_empty_roles.esm', 'lib_empty_coupling.esm'])(
    'validating %s reports only the empty payload',
    (name) => {
      const result = validate(loadPath(cl(name)))
      expect(result.structural_errors.map((e) => e.code)).toEqual([
        'coupling_library_illegal_payload',
      ])
    },
  )

  it('loading a root library refuses component payload', () => {
    expect(errCode(() => loadPath(cl('lib_declares_models.esm')))).toBe(
      'coupling_library_illegal_payload',
    )
  })

  // --- Invalid imports (defect in the assembly bind; driven via flatten) --

  const importCases: Array<[string, string]> = [
    ['import_role_unbound.esm', 'coupling_import_role_unbound'],
    ['import_unknown_role.esm', 'coupling_import_unknown_role'],
    ['import_bind_not_a_component.esm', 'coupling_import_bind_not_a_component'],
    ['import_not_library.esm', 'coupling_import_not_library'],
  ]
  it.each(importCases)('invalid import %s -> %s', (file, code) => {
    expect(errCode(() => flatten(loadPath(cl(file)), { basePath: dir }))).toBe(code)
  })

  // --- Mis-bind caught downstream (RFC §11 / §4.1 / §7) -------------------

  it('mis-bind: expansion succeeds; the expanded edge fails as unresolved_scoped_ref', () => {
    const p = cl('import_misbind_downstream.esm')
    // Binding is structurally complete, so expansion itself does NOT throw.
    const expanded = expandFixture(p)
    expect(expanded).toHaveLength(5)

    // The mis-bind (Spread -> RothermelNoW0, which lacks `w0`) surfaces on the
    // expanded edge as the existing unresolved_scoped_ref — the same diagnostic
    // a hand-authored bad edge yields.
    //
    // This used to be a KNOWN GAP: flatten() did not re-run scoped-ref
    // resolution on expanded edges (the check lived only in validate.ts, which
    // iterates the UN-expanded coupling), so flatten() SUCCEEDED and the test
    // drove the diagnostic through validate() instead. The `variable_map`
    // endpoint preflight closes it — a mis-bound edge is now caught where the
    // manifest always said it should be ("site": "flatten") — so both routes
    // are asserted below.
    expect(errCode(() => flatten(loadPath(p), { basePath: dir }))).toBe('unresolved_scoped_ref')

    const expandedFile = { ...readJson(p), coupling: expanded }
    const result = validate(expandedFile)
    const misbind = result.structural_errors.find((e) => e.code === 'unresolved_scoped_ref')
    expect(misbind).toBeDefined()
    expect(JSON.stringify(misbind?.details)).toContain('w0')

    // validate() on the SOURCE document now reports it too (esm-spec §10.10.3):
    // the import is expanded against the loader's recorded base and the finding
    // is re-pointed at the import entry. The base a `loadPath` recorded is
    // enough — no `basePath` option — or `validate(loadPath(p))` would resolve
    // the ref against the working directory instead of the document's own.
    for (const source of [validate(loadPath(p)), validate(loadPath(p), { basePath: dir })]) {
      expect(
        source.structural_errors.some(
          (e) =>
            e.code === 'unresolved_scoped_ref' && (e.details as any)?.coupling_import !== undefined,
        ),
      ).toBe(true)
    }
    const source = validate(loadPath(p), { basePath: dir })
    const attributed = source.structural_errors.find(
      (e) =>
        e.code === 'unresolved_scoped_ref' && (e.details as any)?.coupling_import !== undefined,
    )
    expect(attributed).toBeDefined()
    expect(attributed?.path).toBe('/coupling/0')
    expect((attributed?.details as any)?.bound_component).toBe('RothermelNoW0')
    expect((attributed?.details as any)?.role).toBe('Spread')
    // Without a basePath validate() does no file I/O, so it cannot open the
    // library and reports nothing about the import.
    const noBase = validate(readJson(p))
    expect(
      noBase.structural_errors.some((e) => (e.details as any)?.coupling_import !== undefined),
    ).toBe(false)
  })

  // --- Cross-kind rejection ----------------------------------------------

  it('subsystem ref targeting a coupling library -> subsystem_ref_is_coupling_library', async () => {
    const p = cl('subsystem_ref_to_library.esm')
    const f = loadPath(p)
    expect(await errCodeAsync(() => resolveSubsystemRefs(f, path.dirname(p)))).toBe(
      'subsystem_ref_is_coupling_library',
    )
  })

  it('template import targeting a coupling library -> operator_import_is_coupling_library', () => {
    const p = cl('template_import_to_library.esm')
    expect(errCode(() => loadString(readText(p), { basePath: path.dirname(p) }))).toBe(
      'operator_import_is_coupling_library',
    )
  })

  // --- coupletype removal (schema failure) --------------------------------

  const coupletypeCases = ['coupletype_model.esm', 'coupletype_reaction_system.esm']
  it.each(coupletypeCases)('%s carrying coupletype fails schema validation', (file) => {
    const errors = validateSchema(readJson(cl(file)))
    expect(errors.length).toBeGreaterThan(0)
    expect(errors.some((e) => e.keyword === 'additionalProperties')).toBe(true)
  })
})
