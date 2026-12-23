/**
 * Static checks on every inline test (esm-spec §6.6), decidable from the document
 * alone and so owed by every binding, executing or not:
 *
 * - an assertion `variable` that is a bare name (element suffix removed) the
 *   asserting component does not declare is `undefined_variable` (§6.6.3); a
 *   dotted target names a declaration elsewhere and is resolved by the runtime;
 * - an `initial_conditions` / `parameter_overrides` key that matches no declared
 *   name under the §6.6.2 rules is `unknown_override_key`; skipped when the
 *   document still holds an unresolved `{ref}` mount a key could name into;
 * - inline array data as an override value that does not match its target's
 *   declared shape is `inline_array_shape_mismatch` (§6.6.2), decided when
 *   every axis of that shape has a load-time extent;
 * - an assertion whose form does not match the declared rank of its target is
 *   `assertion_rank_mismatch` (§6.6.5), and its `coords` that do not name one
 *   cell of that target are `assertion_coords_invalid` (§6.6.5 convention 1).
 */

import { forEachChild, isExprNode } from '../expression.js'
import { ERROR_CODES } from '../errors.js'
import { pointerToken, qualifiedName } from '../json-pointer.js'
import { numericValue } from '../numeric-literal.js'
import type { EsmFile } from '../types.js'
import { inlineArrayShapeFault, shapeExtents } from './inline-array-shape.js'
import { independentVariableName } from './model-checks.js'
import type { StructuralError } from './types.js'

type JsonObject = Record<string, unknown>
type Section = 'models' | 'reaction_systems'

const SECTIONS: readonly Section[] = ['models', 'reaction_systems']
const ELEMENT_SUFFIX = /^(.*?)\[[^\]]*\]$/

function isObject(value: unknown): value is JsonObject {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

function entries(value: unknown): [string, unknown][] {
  return isObject(value) ? Object.entries(value) : []
}

/** `u[1]` -> `['u', true]`; a name without an element suffix is unchanged. */
function stripElementSuffix(name: string): [string, boolean] {
  const m = ELEMENT_SUFFIX.exec(name)
  return m ? [m[1], true] : [name, false]
}

/**
 * The names an assertion may target by a bare name, mapped to the declared
 * `shape` (empty when absent): a model's `variables`, or a reaction system's
 * `species` (which carry no shape) and `parameters`.
 */
function targetDeclarations(component: JsonObject, section: Section): Map<string, string[]> {
  const shapeOf = (decl: unknown): string[] =>
    isObject(decl) && Array.isArray(decl.shape) ? (decl.shape as string[]) : []
  const out = new Map<string, string[]>()
  if (section === 'models') {
    for (const [name, decl] of entries(component.variables)) out.set(name, shapeOf(decl))
  } else {
    for (const [name] of entries(component.species)) out.set(name, [])
    for (const [name, decl] of entries(component.parameters)) out.set(name, shapeOf(decl))
  }
  return out
}

interface DeclaredNames {
  names: Map<string, string[]>
  namespaces: Set<string>
  complete: boolean
}

/**
 * The document's declared names qualified as a flatten qualifies them
 * (`<component>.<name>`, `<component>.<subsystem>.<name>` at any depth), the
 * component and subsystem names §6.6.2 rule 2 validates a key's leading segments
 * against, and whether every mount is resolved.
 */
function declaredOverrideNames(esmFile: EsmFile): DeclaredNames {
  const out: DeclaredNames = { names: new Map(), namespaces: new Set(), complete: true }
  const walk = (prefix: string, component: unknown, section: Section): void => {
    if (!isObject(component) || 'ref' in component) {
      out.complete = false
      return
    }
    out.namespaces.add(prefix.slice(prefix.lastIndexOf('.') + 1))
    for (const [name, shape] of targetDeclarations(component, section)) {
      out.names.set(`${prefix}.${name}`, shape)
    }
    for (const [subName, sub] of entries(component.subsystems)) {
      walk(`${prefix}.${subName}`, sub, section)
    }
  }
  const doc = esmFile as unknown as JsonObject
  for (const section of SECTIONS) {
    for (const [name, component] of entries(doc[section])) walk(name, component, section)
  }
  return out
}

/**
 * Whether `key` reaches a declared name under §6.6.2 rules 1-3: an exact hit; a
 * dotted suffix of the key that is a name, every dropped leading segment naming a
 * component or subsystem; or the key a dotted suffix of some name. Ambiguity is a
 * runtime diagnostic, so one match suffices.
 */
function overrideKeyMatches(key: string, declared: DeclaredNames): boolean {
  if (declared.names.has(key)) return true
  const parts = key.split('.')
  for (let i = 1; i < parts.length; i++) {
    if (
      declared.names.has(parts.slice(i).join('.')) &&
      parts.slice(0, i).every((p) => declared.namespaces.has(p))
    ) {
      return true
    }
  }
  const tail = `.${key}`
  for (const name of declared.names.keys()) if (name.endsWith(tail)) return true
  return false
}

/** The unambiguous declaration for an override in its owner's scope. */
function uniqueOverrideTarget(
  owner: string,
  key: string,
  declared: DeclaredNames,
): string | undefined {
  for (const exact of [`${owner}.${key}`, key]) {
    if (declared.names.has(exact)) return exact
  }
  const parts = key.split('.')
  for (let i = 1; i < parts.length; i++) {
    const suffix = parts.slice(i).join('.')
    if (declared.names.has(suffix) && parts.slice(0, i).every((p) => declared.namespaces.has(p))) {
      return suffix
    }
  }
  const matches = [...declared.names.keys()].filter((name) => name.endsWith(`.${key}`))
  return matches.length === 1 ? matches[0] : undefined
}

const REFERENCE_MENTIONS_TIME =
  "inline `reference` mentions `t`, which esm-spec §6.6.5 does not admit: a reference's free variables are the field's dimension names, and its other names are the model's parameters. A reference is evaluated at build time, where the independent variable has no value, so `t` would silently read 0 rather than the asserted time."

function referenceMentionsTime(expr: unknown, independent: string): boolean {
  if (typeof expr === 'string') return expr === independent
  if (!isExprNode(expr)) return false
  if (
    expr.output_idx?.includes(independent) ||
    Object.hasOwn(expr.ranges ?? {}, independent) ||
    expr.var === independent
  ) {
    return false
  }
  let found = false
  forEachChild(expr, (child) => {
    found ||= referenceMentionsTime(child, independent)
  })
  return found
}

/** Suffixes carried by exactly one declared scalar parameter (§6.6.5). */
export function declaredParameterSuffixes(esmFile: EsmFile): ReadonlySet<string> {
  const replaced = new Set(
    (esmFile.coupling ?? []).flatMap((entry) => {
      if (entry.type !== 'variable_map') return []
      const transform = typeof entry.transform === 'string' ? entry.transform.toLowerCase() : ''
      return ['', 'param_to_var', 'conversion_factor'].includes(transform) ? [entry.to] : []
    }),
  )
  const counts = new Map<string, number>()
  const add = (name: string): void => {
    if (replaced.has(name)) return
    for (let dot = name.indexOf('.'); dot >= 0; dot = name.indexOf('.', dot + 1)) {
      const suffix = name.slice(dot + 1)
      counts.set(suffix, (counts.get(suffix) ?? 0) + 1)
    }
  }
  const walk = (prefix: string, value: unknown, section: Section): void => {
    if (!isObject(value) || 'ref' in value) return
    for (const [name, variable] of entries(
      section === 'models' ? value.variables : value.parameters,
    )) {
      if (
        isObject(variable) &&
        (section === 'reaction_systems' || variable.type === 'parameter') &&
        !(Array.isArray(variable.shape) && variable.shape.length > 0)
      ) {
        add(`${prefix}.${name}`)
      }
    }
    for (const [name, child] of entries(value.subsystems)) walk(`${prefix}.${name}`, child, section)
  }
  for (const section of SECTIONS) {
    for (const [name, component] of entries(esmFile[section])) walk(name, component, section)
  }
  return new Set([...counts].filter(([, count]) => count === 1).map(([suffix]) => suffix))
}

const FIELD_LABEL: Record<string, string> = {
  initial_conditions: 'Initial condition',
  parameter_overrides: 'Override',
}

/**
 * Why an assertion's `coords` do not name one cell of a field over `shape`
 * (esm-spec §6.6.5 convention 1), with the axis at fault, or `undefined`. A key
 * that is not an axis of the shape is always decided; an out-of-range position
 * and an unpinned axis of extent > 1 only on an axis with a load-time extent.
 */
function coordsFault(
  coords: JsonObject,
  shape: readonly string[],
  extents: ReadonlyMap<string, number>,
): { axis: string; reason: string } | undefined {
  const shown = `[${shape.join(', ')}]`
  for (const axis of Object.keys(coords)) {
    if (!shape.includes(axis)) {
      return { axis, reason: `coords key '${axis}' is not an index set of its shape ${shown}` }
    }
  }
  for (const [axis, raw] of Object.entries(coords)) {
    const size = extents.get(axis)
    const c = numericValue(raw)
    if (size === undefined || c === undefined) continue
    const index = Math.ceil(c - 0.5)
    if (index < 1 || index > size) {
      return {
        axis,
        reason: `coords ${axis} = ${c} resolves to index ${index}, outside 1..${size}`,
      }
    }
  }
  for (const axis of shape) {
    const size = extents.get(axis)
    if (!Object.hasOwn(coords, axis) && size !== undefined && size > 1) {
      return { axis, reason: `coords leave axis '${axis}' (extent ${size}) unpinned` }
    }
  }
  return undefined
}

/**
 * @param extents - the index sets with a load-time extent (see
 *   `loadTimeExtents`); a shape or `coords` check on any other axis is left to
 *   the build and the inline-test runner.
 */
export function validateInlineTests(
  esmFile: EsmFile,
  extents: ReadonlyMap<string, number> = new Map(),
): StructuralError[] {
  const errors: StructuralError[] = []
  const declaredNames = declaredOverrideNames(esmFile)
  const independent = independentVariableName(esmFile)
  const doc = esmFile as unknown as JsonObject
  for (const section of SECTIONS) {
    for (const [componentName, component] of entries(doc[section])) {
      if (!isObject(component) || 'ref' in component) continue
      const declared = targetDeclarations(component, section)
      const tests = Array.isArray(component.tests) ? component.tests : []
      tests.forEach((test: unknown, ti: number) => {
        if (!isObject(test)) return
        const base = `/${section}/${componentName}/tests/${ti}`
        if (declaredNames.complete) {
          for (const field of ['initial_conditions', 'parameter_overrides']) {
            const overrides = test[field]
            for (const [key, value] of entries(overrides)) {
              const [bareKey] = stripElementSuffix(key)
              const path = `${base}/${field}/${pointerToken(key)}`
              if (!overrideKeyMatches(bareKey, declaredNames)) {
                errors.push({
                  path,
                  code: ERROR_CODES.UNKNOWN_OVERRIDE_KEY,
                  message: `Override key "${key}" in ${field} matches no declared name`,
                  details: { key, field },
                })
              } else if (Array.isArray(value)) {
                const target = uniqueOverrideTarget(componentName, bareKey, declaredNames)
                if (
                  target !== undefined &&
                  key === bareKey &&
                  target !== key &&
                  isObject(overrides) &&
                  Object.hasOwn(overrides, target)
                )
                  continue
                const shape = target === undefined ? undefined : declaredNames.names.get(target)
                if (shape?.length === 0) {
                  errors.push({
                    path,
                    code: ERROR_CODES.ARRAY_OVERRIDE_WITHOUT_SHAPE,
                    message: `Inline array override "${key}" in ${field} requires a non-empty shape`,
                    details: { key, field },
                  })
                } else if (shape !== undefined) {
                  const known = shapeExtents(shape, extents)
                  const fault = known && inlineArrayShapeFault(value, shape, known)
                  if (fault) {
                    errors.push({
                      path,
                      code: ERROR_CODES.INLINE_ARRAY_SHAPE_MISMATCH,
                      message: `${FIELD_LABEL[field]} '${key}' for variable '${target}': ${fault} (esm-spec §6.6.2)`,
                      details: { variable: key, shape, extents: known },
                    })
                  }
                }
              }
            }
          }
        }
        const assertions = Array.isArray(test.assertions) ? test.assertions : []
        assertions.forEach((assertion: unknown, ai: number) => {
          if (!isObject(assertion) || typeof assertion.variable !== 'string') return
          const [bare, isElement] = stripElementSuffix(assertion.variable)
          const pointer = `${base}/assertions/${ai}`
          const axes =
            declaredNames.names.get(`${componentName}.${bare}`) ?? declaredNames.names.get(bare)
          if (
            axes !== undefined &&
            !axes.includes(independent) &&
            referenceMentionsTime(assertion.reference, independent)
          ) {
            errors.push({
              path: `${pointer}/reference`,
              code: ERROR_CODES.REFERENCE_MENTIONS_TIME,
              message: REFERENCE_MENTIONS_TIME.replaceAll('`t`', `\`${independent}\``),
              details: { variable: independent },
            })
          }
          if (bare.includes('.')) return
          const shown = qualifiedName(pointer, bare)
          const shape = declared.get(bare)
          if (shape === undefined) {
            errors.push({
              path: `${pointer}/variable`,
              code: ERROR_CODES.UNDEFINED_VARIABLE,
              message: `Variable "${shown}" referenced in assertion variable but not declared`,
              details: { variable: bare },
            })
            return
          }
          if (isElement) return
          const selects =
            (assertion.coords !== undefined && assertion.coords !== null) ||
            (assertion.reduce !== undefined && assertion.reduce !== null)
          if (shape.length > 0 && !selects) {
            errors.push({
              path: pointer,
              code: ERROR_CODES.ASSERTION_RANK_MISMATCH,
              message: `Assertion on shaped variable "${shown}" selects no scalar (give coords, reduce, or an element name)`,
              details: { variable: bare, shape },
            })
          } else if (shape.length === 0 && selects) {
            errors.push({
              path: pointer,
              code: ERROR_CODES.ASSERTION_RANK_MISMATCH,
              message: `Assertion on scalar variable "${shown}" carries coords or reduce`,
              details: { variable: bare, shape: [] },
            })
          } else if (shape.length > 0 && isObject(assertion.coords)) {
            const fault = coordsFault(assertion.coords, shape, extents)
            if (fault) {
              errors.push({
                path: pointer,
                code: ERROR_CODES.ASSERTION_COORDS_INVALID,
                message: `Assertion on "${shown}": ${fault.reason} (esm-spec §6.6.5)`,
                details: { variable: bare, shape, axis: fault.axis },
              })
            }
          }
        })
      })
    }
  }
  return errors
}
