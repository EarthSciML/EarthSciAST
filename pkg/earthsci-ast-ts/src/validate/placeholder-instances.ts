/**
 * The intermediate equations of an operator model (esm-spec §6.4): an observed
 * unknown of an operator model that depends on `_var` exists once per ODE state
 * the model is composed onto, in the instance scope of that state
 * (`Advection.Chemistry.O3.flux`).
 *
 * This is what flatten and the reference checks share. The instances themselves
 * are made in flatten.ts.
 */

import type {
  CouplingEntry,
  EsmFile,
  Expression,
  ExpressionNode,
  Model,
  ReactionSystem,
} from '../types.js'
import { derivativeTarget } from '../classification.js'
import { forEachChild } from '../expression.js'
import { expandCouplingImports } from '../coupling-imports.js'
import { isInitializationEquation } from '../initialization.js'

/**
 * The operator-model placeholder (esm-spec §6.4). A GLOBAL sentinel: it is never
 * namespaced, and it is exempt from `translate`-endpoint qualification.
 */
export const PLACEHOLDER_VAR = '_var'

// An `args` slot is optional at runtime (expression.ts `forEachChild`).
function isNode(e: unknown): e is ExpressionNode {
  return typeof e === 'object' && e !== null && typeof (e as { op?: unknown }).op === 'string'
}

/** Every name in `exprs`, the plain strings of a `join` included. */
export function namesRead(...exprs: ReadonlyArray<Expression | undefined>): Set<string> {
  const names = new Set<string>()
  const seen = new Set<unknown>()
  const visit = (expr: unknown): void => {
    if (typeof expr === 'string') names.add(expr)
    if (!isNode(expr) || seen.has(expr)) return
    seen.add(expr)
    forEachChild(expr, visit)
    const { join } = expr as { join?: unknown }
    if (!Array.isArray(join)) return
    for (const clause of join as Array<{
      on?: unknown[]
      overlap?: { src_env?: unknown[]; tgt_env?: unknown[] }
    } | null>) {
      const { src_env: src = [], tgt_env: tgt = [] } = clause?.overlap ?? {}
      for (const name of [...(clause?.on ?? []).flat(), ...src, ...tgt]) {
        if (typeof name === 'string') names.add(name)
      }
    }
  }
  exprs.forEach(visit)
  return names
}

/** What an equation defines (`undefined` for a constraint) and the names in it. */
export interface EquationNames {
  defines: string | undefined
  names: ReadonlySet<string>
}

/**
 * Those of `unknowns` that depend on `_var` (esm-spec §6.4), in their order: an
 * equation that defines one reads `_var`, or reads another such unknown. An
 * implicit constraint defines the algebraic unknowns it holds. `others` are
 * unknowns of other operator models composed onto the same system that do.
 */
export function placeholderDependents(
  unknowns: readonly string[],
  equations: readonly EquationNames[],
  others: readonly string[] = [],
): string[] {
  const defined = new Set(equations.map((eq) => eq.defines))
  const algebraic = unknowns.filter((name) => !defined.has(name))
  const reads = new Map(unknowns.map((name) => [name, new Set<string>()]))
  for (const { defines, names } of equations) {
    const targets = defines === undefined ? algebraic.filter((n) => names.has(n)) : [defines]
    for (const target of targets) names.forEach((name) => reads.get(target)?.add(name))
  }
  const found = new Set([PLACEHOLDER_VAR, ...others])
  for (let size = 0; size !== found.size;) {
    size = found.size
    for (const [name, names] of reads) {
      if ([...names].some((read) => found.has(read))) found.add(name)
    }
  }
  return unknowns.filter((name) => found.has(name))
}

/**
 * The variable an equation's left-hand side defines or differentiates: `x` for
 * `x` and `D(x, t)`, an element `x[k]` or `D(x[k], t)` of either, and either
 * written per element, `faq{k}(…)`. `undefined` for any other form (e.g. an
 * algebraic constraint).
 */
export function lhsDependentVar(lhs: Expression | undefined): string | undefined {
  if (typeof lhs === 'string') return lhs
  if (lhs === undefined || !isNode(lhs)) return undefined
  if (lhs.op === 'faq') return lhsDependentVar((lhs as { expr?: Expression }).expr)
  return lhs.op === 'D' || lhs.op === 'index' ? lhsDependentVar(lhs.args?.[0]) : undefined
}

/** The entries of `coupling`, a `coupling_import` that can be read expanded. */
function knownCoupling(file: EsmFile): CouplingEntry[] {
  return (file.coupling ?? []).flatMap((entry): CouplingEntry[] => {
    if (entry.type !== 'coupling_import') return [entry]
    // Without a base the library's `ref` has no location; flatten expands it.
    if (file.couplingImportBase === undefined) return []
    const single = { ...file, coupling: [entry] } as EsmFile
    Object.defineProperty(single, 'couplingImportBase', { value: file.couplingImportBase })
    try {
      return expandCouplingImports(single) ?? []
    } catch {
      return [] // reported by the check of the import itself
    }
  })
}

type Component = Model | ReactionSystem

/** Visit `component` and its inline subsystems, each with its scoped name. */
function forEachScope(
  component: Component,
  scope: string,
  visit: (component: Component, scope: string) => void,
): void {
  if ('ref' in component) return
  visit(component, scope)
  for (const [key, child] of Object.entries(component.subsystems ?? {})) {
    forEachScope(child as Component, `${scope}.${key}`, visit)
  }
}

/** A name read in `component`, at `scope`, by its full scoped name. */
function scopedName(name: string, component: Component, scope: string): string {
  const head = name.split('.', 1)[0]!
  if (name === PLACEHOLDER_VAR) return name
  return head === name || Object.hasOwn(component.subsystems ?? {}, head)
    ? `${scope}.${name}`
    : name
}

/** Whether `name` is an ODE state (esm-spec §6.3.1) of the document. */
function isOdeStateOf(file: EsmFile, name: string): boolean {
  let found = false
  for (const [root, model] of Object.entries(file.models ?? {})) {
    forEachScope(model as Model, root, (component, scope) => {
      for (const { lhs } of (component as Model).equations ?? []) {
        const target = derivativeTarget(lhs)
        found ||= target !== undefined && scopedName(target, component, scope) === name
      }
    })
  }
  for (const [root, system] of Object.entries(file.reaction_systems ?? {})) {
    forEachScope(system as ReactionSystem, root, (component, scope) => {
      for (const [key, declared] of Object.entries((component as ReactionSystem).species ?? {})) {
        found ||= `${scope}.${key}` === name && declared.constant !== true
      }
    })
  }
  return found
}

/**
 * The authored name of the intermediate that `reference` can name an instance
 * of, or `undefined`: the intermediate of an operator model, in the scope of an
 * ODE state of a component that an `operator_compose` entry names. Which
 * instances exist depends on what the entries merge, and flatten refuses a
 * reference to one that does not; a check of the document as written resolves
 * the name to the authored declaration.
 */
export function instanceDeclaration(reference: string, file: EsmFile): string | undefined {
  const [operator, head, ...rest] = reference.split('.') as [string, string?, ...string[]]
  const models = file.models ?? {}
  if (head === undefined || rest.length < 2 || !Object.hasOwn(models, operator)) return undefined
  const model = models[operator] as Model
  if ('ref' in model || Object.hasOwn(model.subsystems ?? {}, head)) return undefined
  const composed = knownCoupling(file).flatMap((entry) =>
    entry.type === 'operator_compose' ? [entry.systems] : [],
  )
  if (!composed.some(([, b]) => b === operator) || !composed.flat().includes(head)) return undefined

  const unknowns: string[] = []
  const equations: EquationNames[] = []
  forEachScope(model, operator, (component, scope) => {
    const { variables = {}, equations: own = [] } = component as Model
    for (const [name, v] of Object.entries(variables)) {
      if (v.type === 'unknown') unknowns.push(`${scope}.${name}`)
    }
    for (const eq of own) {
      if (isInitializationEquation(eq)) continue
      const defines = lhsDependentVar(eq.lhs)
      const names = [...namesRead(eq.lhs, eq.rhs)].map((n) => scopedName(n, component, scope))
      equations.push({
        defines: defines === undefined ? undefined : scopedName(defines, component, scope),
        names: new Set(names),
      })
    }
  })
  return placeholderDependents(unknowns, equations).find((name) => {
    const tail = name.slice(operator.length)
    return (
      reference.endsWith(tail) &&
      isOdeStateOf(file, reference.slice(operator.length + 1, -tail.length))
    )
  })
}
