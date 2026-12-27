/**
 * Conformance harness adapter — the intermediate equations of an operator model
 * (TypeScript).
 *
 * Driven by the shared manifest at
 * `tests/conformance/placeholder_instances/manifest.json` (esm-spec §6.4,
 * "Intermediate equations"; CONFORMANCE_SPEC §5.63): an observed unknown of an
 * operator model that depends on `_var` exists once per matched state, in the
 * instance scope of that state (`Advection.Chemistry.O3.flux`).
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { readFileSync } from 'fs'
import { dirname, join } from 'path'
import { fileURLToPath } from 'url'
import { canonicalizeDocument, flatten, loadString, validate } from './index'
import {
  FlattenError,
  OperatorComposeNoMergeError,
  PlaceholderInstanceAmbiguousError,
  PlaceholderScopeNameTakenError,
  PlaceholderUnknownNotRepeatedError,
} from './flatten'

const here = dirname(fileURLToPath(import.meta.url))
const categoryDir = join(here, '..', '..', '..', 'tests', 'conformance', 'placeholder_instances')
const read = (path: string): string => readFileSync(join(categoryDir, path), 'utf-8')

interface Manifest {
  bindings_required: string[]
  cases: Array<{
    id: string
    path: string
    state_variables: string[]
    observed_variables: string[]
    warning: string | null
    warning_names?: string[]
    equations: unknown[]
    declarations?: Record<string, Record<string, unknown>>
    merged_variable_renames: Record<string, string>
    placeholder_instances: Record<string, string[]>
  }>
  refusals: Array<{ id: string; path: string; code: string; message_names: string[] }>
}
const manifest = JSON.parse(read('manifest.json')) as Manifest

const ERROR_FOR_CODE: Record<string, new (message: string) => FlattenError> = {
  placeholder_instance_ambiguous: PlaceholderInstanceAmbiguousError,
  placeholder_scope_name_taken: PlaceholderScopeNameTakenError,
  placeholder_unknown_not_repeated: PlaceholderUnknownNotRepeatedError,
  unresolved_scoped_ref: FlattenError,
  operator_compose_no_merge: OperatorComposeNoMergeError,
}

let warnings: string[] = []
beforeEach(() => {
  warnings = []
  vi.spyOn(console, 'warn').mockImplementation((...args) => {
    warnings.push(args.map(String).join(' '))
  })
})
afterEach(() => {
  vi.restoreAllMocks()
})

/** Positions of `names` in `text`, each found. */
function positions(names: readonly string[], text: string): number[] {
  return names.map((name) => {
    expect(text).toContain(name)
    return text.indexOf(name)
  })
}

describe('conformance: intermediates of an operator model', () => {
  it('the manifest is not empty and covers this binding', () => {
    expect(manifest.bindings_required).toContain('typescript')
    expect(manifest.cases.length).toBeGreaterThan(0)
    expect(new Set(manifest.refusals.map((r) => r.code))).toEqual(
      new Set(Object.keys(ERROR_FOR_CODE)),
    )
  })

  it.each(manifest.cases.map((c) => [c.id, c] as const))('%s', (_id, expected) => {
    const file = loadString(read(expected.path))
    const result = validate(file)
    expect([...result.schema_errors, ...result.structural_errors]).toEqual([])
    warnings = []
    const flat = flatten(file)

    expect(
      Object.keys(flat.stateVariables).filter((n) => !Object.hasOwn(flat.observedVariables, n)),
    ).toEqual(expected.state_variables)
    expect(Object.keys(flat.observedVariables)).toEqual(expected.observed_variables)
    const written = flat.equations.map(({ lhs, rhs }) => ({ lhs, rhs }))
    expect(canonicalizeDocument(JSON.parse(JSON.stringify(written)))).toEqual(
      canonicalizeDocument(expected.equations),
    )
    expect(flat.metadata.mergedVariableRenames).toEqual(expected.merged_variable_renames)
    expect(flat.metadata.placeholderInstances).toEqual(expected.placeholder_instances)
    for (const [name, fields] of Object.entries(expected.declarations ?? {})) {
      expect(flat.observedVariables[name]).toMatchObject({ name, ...fields })
    }

    if (expected.warning === null) {
      expect(warnings).toEqual([])
    } else {
      expect(warnings).toHaveLength(1)
      expect(warnings[0]).toContain(expected.warning)
      const at = positions(expected.warning_names!, warnings[0]!)
      expect(at).toEqual([...at].sort((x, y) => x - y))
    }
  })

  it.each(manifest.refusals.map((r) => [r.id, r] as const))('refuses %s', (_id, expected) => {
    let caught: unknown
    try {
      flatten(loadString(read(expected.path)))
    } catch (error) {
      caught = error
    }
    expect(caught).toBeInstanceOf(ERROR_FOR_CODE[expected.code])
    expect((caught as FlattenError).code).toBe(expected.code)
    const at = positions(expected.message_names, (caught as FlattenError).message)
    expect(at).toEqual([...at].sort((x, y) => x - y))
  })
})
