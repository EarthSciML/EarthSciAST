/**
 * Conformance harness adapter — the axes of `_var` (TypeScript).
 *
 * Driven by the shared manifest at
 * `tests/conformance/placeholder_axes/manifest.json` (esm-spec §6.4, "Axes of
 * `_var`" and "Another operator model's intermediate"; CONFORMANCE_SPEC §5.64).
 * This binding has no evaluator, so it checks names, shapes and refusals.
 */

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { readFileSync } from 'fs'
import { dirname, join } from 'path'
import { fileURLToPath } from 'url'
import { flatten, loadPath, resolveSubsystemRefs, validate } from './index'

const here = dirname(fileURLToPath(import.meta.url))
const categoryDir = join(here, '..', '..', '..', 'tests', 'conformance', 'placeholder_axes')

interface Manifest {
  bindings_required: string[]
  cases: Array<{
    id: string
    path: string
    state_variables: string[]
    observed_variables: string[]
    shapes: Record<string, string[]>
    warning: string | null
  }>
  refusals: Array<{ id: string; path: string; code: string; message_names: string[] }>
}
const manifest = JSON.parse(readFileSync(join(categoryDir, 'manifest.json'), 'utf-8')) as Manifest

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

describe('conformance: the axes of `_var`', () => {
  it('the manifest is not empty and covers this binding', () => {
    expect(manifest.bindings_required).toContain('typescript')
    expect(manifest.cases.length).toBeGreaterThan(0)
    expect(manifest.refusals.length).toBeGreaterThan(0)
  })

  it.each(manifest.cases.map((c) => [c.id, c] as const))('%s', async (_id, expected) => {
    const file = loadPath(join(categoryDir, expected.path))
    await resolveSubsystemRefs(file, join(categoryDir, 'fixtures'))
    const result = validate(file)
    expect([...result.schema_errors, ...result.structural_errors]).toEqual([])
    warnings = []
    const flat = flatten(file)
    expect(
      Object.keys(flat.stateVariables).filter((n) => !Object.hasOwn(flat.observedVariables, n)),
    ).toEqual(expected.state_variables)
    expect(Object.keys(flat.observedVariables)).toEqual(expected.observed_variables)
    const variables = { ...flat.stateVariables, ...flat.observedVariables }
    const shapes = Object.keys(expected.shapes).map((name) => [name, variables[name]?.shape])
    expect(Object.fromEntries(shapes)).toEqual(expected.shapes)
    expect(JSON.stringify(flat.equations)).not.toContain('"_var"')
    expect(warnings).toHaveLength(expected.warning === null ? 0 : 1)
    if (expected.warning !== null) expect(warnings[0]).toContain(expected.warning)
  })

  it.each(manifest.refusals.map((r) => [r.id, r] as const))('refuses %s', (_id, expected) => {
    let caught: unknown
    try {
      const file = loadPath(join(categoryDir, expected.path))
      const [finding] = validate(file).structural_errors
      if (finding?.code === expected.code) throw finding
      flatten(file)
    } catch (error) {
      caught = error
    }
    const { code, message } = caught as { code: string; message: string }
    expect(code).toBe(expected.code)
    for (const name of expected.message_names) expect(message).toContain(name)
  })
})
