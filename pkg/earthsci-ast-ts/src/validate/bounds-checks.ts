/**
 * The structural rules for a model variable's `lb` / `ub` (esm-spec §6.3.2):
 *
 * 1. a reference that resolves to no variable — `undefined_variable`;
 * 2. a referenced variable whose declared shape is neither scalar nor the
 *    bounded variable's — `variable_bound_shape_mismatch`;
 * 3. a reference to the bounded variable itself, or to an observed whose
 *    definition reads it, directly or through other observeds —
 *    `variable_bound_circular`;
 * 4. two number bounds with `lb > ub` — `variable_bounds_inverted`.
 *
 * A bound is a number, a reference (a string), or (Q-151) any expression, whose
 * every free reference is checked by rules 1-3 at the bound's pointer, with
 * `details.reference` the offending reference inside it. A reference resolves
 * exactly as a variable reference in the declaring model's expressions (esm-spec
 * §4.6, "References inside a component"; Q-150): {@link scopedNameFrom}, the
 * resolver the `circular_dependency` graph uses (esm-spec §4.9.7). As in an
 * equation, an expression bound may read the independent variable and the
 * conventional spatial coordinates without declaring them. Rule 3 walks the same
 * observed definitions as that graph ({@link documentObservedReads}). Rules 2
 * and 3 are skipped for a reference rule 1 reports.
 */

import { ERROR_CODES } from '../errors.js'
import { numericValue } from '../numeric-literal.js'
import type { EsmFile, Model, ReactionSystem, SubsystemRef } from '../types.js'
import type { StructuralError } from './types.js'
import { forEachUnboundName, isExprNode } from '../expression.js'
import { indexSymbolsAt, isInlineModel, scopedNameFrom } from './expr-utils.js'
import { implicitNames } from './model-checks.js'
import { documentObservedReads, type ObservedReads } from './coupling-checks.js'

const SIDES = ['lb', 'ub'] as const

/** A declared shape as compared by rule 2: `[]` for scalar (omitted, `null` or empty). */
function declaredShape(shape: unknown): string[] {
  return Array.isArray(shape) ? (shape as string[]) : []
}

function sameShape(a: string[], b: string[]): boolean {
  return a.length === b.length && a.every((name, i) => name === b[i])
}

/**
 * The references a bound makes: the string itself in the reference form, every
 * free reference of an expression bound (binder symbols excluded), and none for
 * a number.
 */
function boundReferences(bound: unknown): Iterable<string> {
  if (typeof bound === 'string') return bound === '' ? [] : [bound]
  if (!isExprNode(bound)) return []
  const references = new Set<string>()
  forEachUnboundName(bound, (name) => references.add(name), indexSymbolsAt)
  return references
}

function showShape(shape: string[]): string {
  return shape.length === 0 ? '(scalar)' : `[${shape.join(', ')}]`
}

/**
 * Every variable a bound can name, keyed by full scoped name, with its declared
 * shape: the variables of inline models and subsystems at any depth, and the
 * species (always scalar) and parameters of reaction systems.
 */
function declaredShapes(esmFile: EsmFile): Map<string, string[]> {
  const shapes = new Map<string, string[]>()
  const walkModel = (scope: string, model: Model): void => {
    for (const [name, variable] of Object.entries(model.variables ?? {})) {
      shapes.set(`${scope}.${name}`, declaredShape(variable.shape))
    }
    for (const [name, sub] of Object.entries(model.subsystems ?? {})) {
      if (isInlineModel(sub)) walkModel(`${scope}.${name}`, sub)
    }
  }
  const walkReactions = (scope: string, rs: ReactionSystem | SubsystemRef): void => {
    if ('ref' in rs) return
    for (const name of Object.keys(rs.species ?? {})) shapes.set(`${scope}.${name}`, [])
    for (const [name, param] of Object.entries(rs.parameters ?? {})) {
      shapes.set(`${scope}.${name}`, declaredShape((param as { shape?: unknown }).shape))
    }
    for (const [name, sub] of Object.entries(rs.subsystems ?? {})) {
      walkReactions(`${scope}.${name}`, sub)
    }
  }
  for (const [name, model] of Object.entries(esmFile.models ?? {})) {
    if (isInlineModel(model)) walkModel(name, model)
  }
  for (const [name, rs] of Object.entries(esmFile.reaction_systems ?? {})) {
    walkReactions(name, rs)
  }
  return shapes
}

/**
 * The chain of observeds from `start` whose definitions lead to `target`
 * (`[start, ..., target]`), or `undefined` when none does. Only an observed has
 * a definition to follow; a state, a parameter, an algebraic unknown or a
 * species ends the walk.
 */
function dependenceChain(
  start: string,
  target: string,
  reads: Map<string, ObservedReads>,
  esmFile: EsmFile,
): string[] | undefined {
  const parent = new Map<string, string>([[start, start]])
  const pending = [start]
  while (pending.length > 0) {
    const node = pending.pop()!
    const definition = reads.get(node)
    if (definition === undefined) continue
    for (const ref of definition.refs) {
      const next = scopedNameFrom(ref, definition.scope, definition.model, esmFile)
      if (next === undefined || parent.has(next)) continue
      parent.set(next, node)
      if (next === target) {
        const chain = [next]
        for (let at = node; ; at = parent.get(at)!) {
          chain.unshift(at)
          if (at === start) return chain
        }
      }
      pending.push(next)
    }
  }
  return undefined
}

/**
 * Check the bounds of every variable of the inline models and subsystems of
 * `esmFile`, at any depth (esm-spec §6.3.2). Flatten uses resolution-only
 * mode because a bound travels through namespacing as reference metadata.
 */
export function validateVariableBounds(
  esmFile: EsmFile,
  { resolutionOnly = false } = {},
): StructuralError[] {
  const errors: StructuralError[] = []
  let shapes: Map<string, string[]> | undefined
  let reads: Map<string, ObservedReads> | undefined
  let implicit: Set<string> | undefined

  const checkModel = (scope: string, path: string, model: Model): void => {
    // A name relative to this model, for messages: `a` rather than `M.a`.
    const local = (name: string): string =>
      name.startsWith(`${scope}.`) ? name.slice(scope.length + 1) : name

    for (const [name, variable] of Object.entries(model.variables ?? {})) {
      if (variable.lb === undefined && variable.ub === undefined) continue
      const varPath = `${path}/variables/${name}`
      const self = `${scope}.${name}`

      for (const side of SIDES) {
        const bound: unknown = variable[side]
        const expression = typeof bound !== 'string'
        for (const reference of boundReferences(bound)) {
          shapes ??= declaredShapes(esmFile)
          implicit ??= implicitNames(esmFile)
          const at = `${varPath}/${side}`
          // In an expression bound, `reference` is one name inside it.
          const what = `The ${side} of '${name}' ${expression ? 'reads' : 'refers to'}`

          // A bare name is a variable of this model; `shapes` holds every
          // declared one, so a lookup miss is an unresolved reference.
          const target = scopedNameFrom(reference, scope, model, esmFile)
          const targetShape = target === undefined ? undefined : shapes.get(target)
          if (target === undefined || targetShape === undefined) {
            if (expression && implicit.has(reference)) continue
            errors.push({
              path: at,
              code: ERROR_CODES.UNDEFINED_VARIABLE,
              message: `Variable "${reference}" referenced as the ${side} of '${name}' but not declared`,
              details: { variable: reference, bound: side },
            })
            continue
          }

          if (resolutionOnly) continue

          const ownShape = declaredShape(variable.shape)
          if (targetShape.length > 0 && !sameShape(targetShape, ownShape)) {
            errors.push({
              path: at,
              code: ERROR_CODES.VARIABLE_BOUND_SHAPE_MISMATCH,
              message:
                `The ${side} of '${name}' ${expression ? 'reads' : 'references'} '${reference}', shaped ${showShape(targetShape)}; ` +
                `a bound must be scalar or the bounded variable's shape ${showShape(ownShape)}`,
              details: { variable: name, bound: side, reference },
            })
          }

          reads ??= documentObservedReads(esmFile).reads
          const chain = target === self ? [self] : dependenceChain(target, self, reads, esmFile)
          if (chain !== undefined) {
            errors.push({
              path: at,
              code: ERROR_CODES.VARIABLE_BOUND_CIRCULAR,
              message:
                target === self
                  ? `${what} '${name}' itself`
                  : `${what} '${reference}', whose definition depends on ` +
                    `'${name}' (${chain.map(local).join(' -> ')})`,
              details: { variable: name, bound: side, reference },
            })
          }
        }
      }

      if (resolutionOnly) continue
      const lb = numericValue(variable.lb)
      const ub = numericValue(variable.ub)
      if (lb !== undefined && ub !== undefined && lb > ub) {
        errors.push({
          path: varPath,
          code: ERROR_CODES.VARIABLE_BOUNDS_INVERTED,
          message: `'${name}' has lb ${lb} greater than ub ${ub}`,
          details: { variable: name, lb, ub },
        })
      }
    }

    for (const [subName, sub] of Object.entries(model.subsystems ?? {})) {
      if (isInlineModel(sub))
        checkModel(`${scope}.${subName}`, `${path}/subsystems/${subName}`, sub)
    }
  }

  for (const [name, model] of Object.entries(esmFile.models ?? {})) {
    if (isInlineModel(model)) checkModel(name, `/models/${name}`, model)
  }
  return errors
}
