/**
 * The axes of `_var` (esm-spec §6.4, "Axes of `_var`"): the version gate and
 * save floor of an operator model's `placeholder`, and the reading of the
 * model's equations for one state. The state's axes that the model does not use
 * are added to every intermediate, as `lift_over` adds axes to a mounted
 * component, whose rewrite (lift-over.ts) is applied.
 */

import { ERROR_CODES } from './errors.js'
import { forEachChild } from './expression.js'
import { pointerToken } from './json-pointer.js'
import { ComponentShapes, liftEquation, replicateDefault } from './lift-over.js'
import { EsmMachineryError } from './lower-expression-templates.js'
import { deepClone, isObject } from './object-utils.js'
import { isElementwiseNode } from './op-registry.js'
import type { Expression, ExpressionNode, Model } from './types.js'
import { PLACEHOLDER_VAR } from './validate/placeholder-instances.js'

/** Whether the document declares an `esm` version below 2.8.0. */
function declaredBelow28(view: Record<string, unknown>): boolean {
  const m = typeof view.esm === 'string' ? /^(\d+)\.(\d+)\.\d+$/.exec(view.esm) : null
  return m !== null && (Number(m[1]) < 2 || (Number(m[1]) === 2 && Number(m[2]) < 8))
}

/** The JSON pointer of the first `placeholder` in the raw `models`, if any. */
function firstPlaceholder(models: unknown, at: string): string | undefined {
  if (!isObject(models)) return undefined
  for (const [name, model] of Object.entries(models)) {
    if (!isObject(model) || typeof model.ref === 'string') continue
    const path = `${at}/${pointerToken(name)}`
    if (model.placeholder !== undefined) return `${path}/placeholder`
    const below = firstPlaceholder(model.subsystems, `${path}/subsystems`)
    if (below !== undefined) return below
  }
  return undefined
}

/** Whether a document that contains a `placeholder` declares an earlier version. */
export function needsPlaceholderVersionFloor(doc: unknown): boolean {
  return (
    isObject(doc) && declaredBelow28(doc) && firstPlaceholder(doc.models, '/models') !== undefined
  )
}

/** Raise a RESOLVED document to the floor, when a mounted leaf brought one in. */
export function raisePlaceholderVersionFloor(doc: unknown): void {
  if (needsPlaceholderVersionFloor(doc)) (doc as Record<string, unknown>).esm = '2.8.0'
}

/** Reject a `placeholder` in a raw document that declares esm < 2.8.0. */
export function rejectPlaceholderTooOld(view: unknown): void {
  if (!needsPlaceholderVersionFloor(view)) return
  const { esm, models } = view as Record<string, unknown>
  throw new EsmMachineryError(
    ERROR_CODES.PLACEHOLDER_VERSION_TOO_OLD,
    `a model's \`placeholder\` arrives at esm 2.8.0; file declares ${String(esm)}. ` +
      `Offending path: ${firstPlaceholder(models, '/models')}`,
  )
}

/**
 * The declared shape of `_var` in the operator model at `path` and in each of
 * its subsystems, by path. A subsystem that declares none has the one around it.
 */
export function declaredAxes(
  model: Model | undefined,
  path: string,
  around?: string[],
  out: Map<string, string[]> = new Map(),
): Map<string, string[]> {
  if (model === undefined || 'ref' in model) return out
  const shape = model.placeholder?.shape ?? around
  if (shape !== undefined) out.set(path, shape)
  for (const [name, sub] of Object.entries(model.subsystems ?? {})) {
    declaredAxes(sub as Model, `${path}.${name}`, shape, out)
  }
  return out
}

interface Sides {
  lhs: Expression
  rhs: Expression
}

function forEachNode(expr: unknown, visit: (node: ExpressionNode) => void): void {
  const seen = new Set<unknown>()
  const walk = (value: unknown): void => {
    if (!isObject(value) || typeof value.op !== 'string' || seen.has(value)) return
    seen.add(value)
    visit(value as unknown as ExpressionNode)
    forEachChild(value as unknown as ExpressionNode, walk)
  }
  walk(expr)
}

/** The index sets of `indexSets` that a loop in `equations` runs over. */
export function loopAxes(
  equations: readonly Sides[],
  indexSets: Record<string, unknown>,
): Set<string> {
  const axes = new Set<string>()
  const add = (name: unknown): void => {
    if (typeof name === 'string' && Object.hasOwn(indexSets, name)) axes.add(name)
  }
  for (const { lhs, rhs } of equations) {
    for (const side of [lhs, rhs]) {
      forEachNode(side, (node) => {
        for (const range of Object.values(node.ranges ?? {})) {
          if (isObject(range)) add(range.from)
        }
        if (node.op === 'integral') [node.var, node.lower, node.upper].forEach(add)
      })
    }
  }
  return axes
}

/**
 * The most axes `equations` give `_var` without a declaration: the subscripts
 * of a gather of it, or the axes of an array that is the right side of its
 * derivative, or an operand there.
 */
export function placeholderRank(equations: readonly Sides[]): number {
  let rank = 0
  for (const { lhs, rhs } of equations) {
    for (const side of [lhs, rhs]) {
      forEachNode(side, ({ op, args = [] }) => {
        if (op === 'index' && args[0] === PLACEHOLDER_VAR) rank = Math.max(rank, args.length - 1)
      })
    }
    if (isObject(lhs) && lhs.op === 'D' && lhs.args?.[0] === PLACEHOLDER_VAR) {
      rank = Math.max(rank, arrayRank(rhs))
    }
  }
  return rank
}

function arrayRank(expr: unknown): number {
  if (!isObject(expr) || typeof expr.op !== 'string') return 0
  const node = expr as unknown as ExpressionNode
  if (node.op === 'makearray') return Math.max(0, ...(node.regions ?? []).map((r) => r.length))
  if (node.op === 'faq') return node.output_idx?.length ?? 0
  if (!isElementwiseNode(node)) return 0
  return Math.max(0, ...(node.args ?? []).map(arrayRank))
}

/** `declared` and the index sets each `[name, definition]` spans (esm-spec §4.3.4). */
export function inferredShapes(
  declared: ReadonlyMap<string, string[]>,
  definitions: ReadonlyMap<string, Expression>,
  indexSets: Record<string, unknown>,
): Map<string, string[]> {
  const variables: Record<string, unknown> = {}
  for (const name of definitions.keys()) variables[name] = {}
  for (const [name, shape] of declared) variables[name] = { shape }
  const equations = [...definitions].map(([lhs, rhs]) => ({ lhs, rhs }))
  const { shapes } = new ComponentShapes({ variables, equations }, indexSets)
  return new Map([...shapes].map(([name, shape]) => [name, shape ?? []]))
}

/** The output loops and the name `x` of the left side `faq(D(index(x, i…)); i…)`. */
function derivativeAtCell(
  lhs: Expression,
): { loops: string[]; name: string; wrt: string | undefined } | undefined {
  if (!isObject(lhs) || lhs.op !== 'faq') return undefined
  const body = (lhs as unknown as ExpressionNode).expr as unknown
  if (!isObject(body) || body.op !== 'D') return undefined
  const [target, ...others] = body.args as unknown[]
  if (others.length > 0 || !isObject(target) || target.op !== 'index') return undefined
  const [name, ...subscripts] = target.args as unknown[]
  const loops = (lhs as unknown as ExpressionNode).output_idx ?? []
  const same = loops.length === subscripts.length && loops.every((s, i) => s === subscripts[i])
  if (!same || typeof name !== 'string') return undefined
  return { loops: loops as string[], name, wrt: body.wrt as string | undefined }
}

/**
 * The equations of an operator model, read for one state.
 *
 * `added` are the state's added axes. `stored` holds the axes of the state
 * (under `_var`) and of its instance of each intermediate, by authored name, and
 * `shapes` the axes of every other name the equations read.
 */
export class StateFrame {
  private readonly sizes: unknown[]
  private readonly placement: Map<string, string[]>
  private readonly foreign: Set<string>

  constructor(
    readonly added: string[],
    readonly stored: ReadonlyMap<string, string[]>,
    private readonly shapes: ReadonlyMap<string, string[]>,
    private readonly indexSets: Record<string, unknown>,
  ) {
    this.sizes = added.map((axis) => (indexSets[axis] as { size?: unknown } | undefined)?.size)
    // An array of another component that has an added axis is read at the cell.
    this.foreign = new Set(
      [...shapes].filter(([, axes]) => axes.some((a) => added.includes(a))).map(([n]) => n),
    )
    this.placement = new Map(stored)
    for (const name of this.foreign) this.placement.set(name, shapes.get(name)!)
  }

  /**
   * The equation for the state, with the names as authored. `placeholder` is the
   * declared shape of `_var` where the equation stands.
   */
  lift({ lhs, rhs }: Sides, placeholder: string[] | undefined, where: string): Sides {
    const own = (axes: string[]): string[] => axes.filter((axis) => !this.added.includes(axis))
    const state = own(this.stored.get(PLACEHOLDER_VAR)!)
    if (
      this.added.length === 0 &&
      (placeholder === undefined ||
        (placeholder.length === state.length && placeholder.every((axis, i) => axis === state[i])))
    ) {
      return { lhs, rhs }
    }
    const variables: Record<string, unknown> = {}
    for (const [name, shape] of this.shapes) variables[name] = { shape }
    for (const [name, axes] of this.placement) variables[name] = { shape: own(axes) }
    variables[PLACEHOLDER_VAR] = {
      shape: placeholder
        ? [...placeholder, ...state.filter((a) => !placeholder.includes(a))]
        : state,
    }
    const table = new ComponentShapes({ variables }, this.indexSets, {
      stored: this.placement,
      lift: this.added,
      foreign: this.foreign,
      placeholderRank: placeholder?.length,
    })

    const derivative = isObject(lhs) && lhs.op === 'D' ? lhs : undefined
    const cell = derivativeAtCell(lhs)
    const target = cell?.name ?? (derivative as unknown as ExpressionNode | undefined)?.args?.[0]
    const equation: Record<string, unknown> = {
      // Whatever the document calls time.
      lhs: target === undefined ? lhs : { op: 'D', args: [target], wrt: 't' },
      rhs: deepClone(cell === undefined ? rhs : this.inLoopsOf(lhs, cell.loops, rhs, where)),
    }
    liftEquation({ equation, path: [] }, table, this.added, this.sizes, where)
    if (cell?.wrt !== undefined) (equation.lhs as { expr: ExpressionNode }).expr.wrt = cell.wrt
    return {
      lhs: derivative === undefined ? (equation.lhs as Expression) : lhs,
      rhs: equation.rhs as Expression,
    }
  }

  /** `rhs` as an array over the loops of a left side written per cell. */
  private inLoopsOf(lhs: Expression, loops: string[], rhs: Expression, where: string): Expression {
    const left = lhs as unknown as ExpressionNode
    if (!isObject(rhs) || rhs.op !== 'faq') return { ...left, expr: rhs } as Expression
    const right = rhs as unknown as ExpressionNode
    if (!right.output_idx?.length) return { ...left, expr: rhs } as Expression
    const range = (node: ExpressionNode, symbol: unknown): string =>
      JSON.stringify(node.ranges?.[symbol as string])
    if (
      right.output_idx.length !== loops.length ||
      loops.some((symbol, i) => range(left, symbol) !== range(right, right.output_idx![i]))
    ) {
      throw new EsmMachineryError(
        ERROR_CODES.LIFT_OVER_UNSUPPORTED,
        `${where}: the right side of a derivative written per cell needs the loops of the left side`,
      )
    }
    return rhs
  }

  /** An array default of the unknown `name`, with a copy for each added cell. */
  liftDefault(name: string, value: unknown, where: string): unknown {
    if (!Array.isArray(value)) return value
    const depth = this.stored.get(name)!.length - this.added.length
    const replicate = (item: unknown, below: number): unknown =>
      below === 0
        ? replicateDefault(item, this.added, this.sizes, where, name)
        : (item as unknown[]).map((entry) => replicate(entry, below - 1))
    return replicate(value, depth)
  }
}
