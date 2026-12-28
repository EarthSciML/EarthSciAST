/**
 * Elementwise application of a definition over array arguments (esm-spec
 * §9.6.11), written into the flattened equations.
 *
 * A definition written for scalar inputs (the `lib/interp.esm` lookups are the
 * motivating case) reads a scalar-role parameter inside a reduction body (a
 * `faq` with no output index) or an `index` subscript. Bound to an array, the
 * substituted expansion reads a whole array where the body needs one value.
 * §9.6.11 gives the application its elementwise meaning: it is evaluated once
 * per element of the array argument.
 *
 * The rule applies to applications only, which the load marks
 * (`template-origin.ts`). An equation `x = rhs` whose right-hand side holds, in
 * elementwise position, an application that reads an array in a value position
 * becomes a `faq` over the result's index sets, and a field initial condition
 * `ic(x)` one over the index sets `x` declares. The body is the right-hand side
 * with each such read, and each array read outside the applications in
 * elementwise position, gathered at the cell, aligned by index-set name
 * (§4.3.4). The Python (`elementwise_lift.py`) and Rust
 * (`src/elementwise_lift.rs`) bindings decide the same shapes the same way.
 */

import type { ExpressionNode } from './generated.js'
import type { Expression } from './types.js'
import type { FlattenedEquation, FlattenedSystem, FlattenedVariable } from './flatten.js'
import { mapChildren } from './expression.js'
import { unionOrigins } from './flatten-contributions.js'
import { structuralDerivativeTarget } from './flatten-tendency.js'
import { isElementwiseNode } from './op-registry.js'
import {
  bareApplication,
  carryTemplateOrigin,
  isArgumentArray,
  markArgumentArray,
  templateOrigin,
  type TemplateOrigin,
} from './template-origin.js'

/** `array_shape_mismatch` (esm-spec §9.6.11, §4.3.4), for the build to raise. */
class ElementwiseLiftRefusal extends Error {}

/** An operand of the walk: a variable, or an array-valued `faq`'s index sets. */
type Operand = string | string[]

interface Read {
  operand: Operand
  /** The application is elementwise in the operand if it is an array. */
  applied: boolean
}

type Shapes = ReadonlyMap<string, string[]>

const NONE: ReadonlySet<string> = new Set()

function asNode(expr: unknown): ExpressionNode | undefined {
  return typeof expr === 'object' &&
    expr !== null &&
    typeof (expr as { op?: unknown }).op === 'string'
    ? (expr as ExpressionNode)
    : undefined
}

const argsOf = (node: ExpressionNode): Expression[] => (node.args ?? []) as Expression[]

function rangesOf(node: ExpressionNode): Record<string, unknown> {
  return ((node as { ranges?: unknown }).ranges ?? {}) as Record<string, unknown>
}

function outputSymbols(node: ExpressionNode): string[] {
  const idx = (node as { output_idx?: unknown }).output_idx
  return Array.isArray(idx) ? idx.filter((s): s is string => typeof s === 'string') : []
}

export const isReduction = (node: ExpressionNode): boolean =>
  node.op === 'faq' && !(node as { output_idx?: unknown[] }).output_idx?.length

/** A `faq`'s body and filter. */
function reductionParts(node: ExpressionNode): Expression[] {
  const { expr, filter } = node as { expr?: Expression; filter?: Expression }
  return [expr, filter].filter((part): part is Expression => part !== undefined)
}

export function boundBy(node: ExpressionNode, bound: ReadonlySet<string>): ReadonlySet<string> {
  return new Set([...bound, ...Object.keys(rangesOf(node))])
}

/**
 * The index sets of an array-valued `faq` whose every output index ranges over a
 * whole one; `undefined` for any other node.
 */
export function producerAxes(node: ExpressionNode): string[] | undefined {
  if (node.op !== 'faq' || isReduction(node)) return undefined
  const axes: string[] = []
  for (const symbol of (node as { output_idx?: unknown[] }).output_idx ?? []) {
    const spec = typeof symbol === 'string' ? rangesOf(node)[symbol] : undefined
    const { from, of } = (spec ?? {}) as { from?: unknown; of?: unknown[] }
    if (typeof from !== 'string' || (of !== undefined && of.length > 0)) return undefined
    axes.push(from)
  }
  return axes
}

/**
 * Whether `node` is an array-valued `faq` with an output index over an inline
 * interval (dense or stepped, whatever part of an index set it covers) or a
 * singleton `1`, so that it does not name an index set for each axis (esm-spec
 * §4.3.4 rule 2).
 */
function isIntervalProducer(node: ExpressionNode): boolean {
  if (node.op !== 'faq' || isReduction(node)) return false
  const outputs = (node as { output_idx?: unknown[] }).output_idx ?? []
  return outputs.some((s) => typeof s !== 'string' || Array.isArray(rangesOf(node)[s]))
}

/**
 * The binding `expr` of a reference with each array-valued `faq` in one of its
 * value positions (itself, an operand of its elementwise operators, a subscript
 * of an `index`, or the body or filter of a reduction) marked as an argument's
 * ({@link isArgumentArray}); `expr` itself when it has none. `memo` holds the
 * answers so far: bindings share their subtrees.
 */
export function markArgumentArrays(expr: Expression, memo: Map<object, Expression>): Expression {
  const node = asNode(expr)
  if (node === undefined) return expr
  if (node.op === 'faq' && !isReduction(node)) return markArgumentArray(node)
  if (node.op !== 'faq' && node.op !== 'index' && !isElementwiseNode(node)) return expr
  const known = memo.get(node)
  if (known !== undefined) return known
  const read = node as { args?: Expression[]; expr?: Expression; filter?: Expression }
  const parts: typeof read = {}
  if (node.op === 'faq') {
    for (const key of ['expr', 'filter'] as const) {
      if (read[key] !== undefined) parts[key] = markArgumentArrays(read[key], memo)
    }
  } else {
    parts.args = argsOf(node).map((a, i) =>
      node.op === 'index' && i === 0 ? a : markArgumentArrays(a, memo),
    )
  }
  const unchanged =
    parts.expr === read.expr &&
    parts.filter === read.filter &&
    (parts.args ?? []).every((a, i) => a === argsOf(node)[i])
  const marked = unchanged
    ? expr
    : carryTemplateOrigin(node, { ...node, ...parts } as ExpressionNode)
  memo.set(node, marked)
  return marked
}

// Shared expansions may occur both inside and outside applications and under
// different reduction binders. Only identical contexts can share a traversal.
function context(bound: ReadonlySet<string>, depth: number): string {
  return bound.size === 0 ? String(depth) : JSON.stringify([depth, ...[...bound].sort()])
}

/**
 * Visit every value position of `expr` (esm-spec §9.6.11). Outside an
 * application those are the operands of elementwise operators, the positions the
 * per-cell reading commutes with. Inside one they are also the body and filter
 * of a reduction `faq` and the subscripts of an `index`, where the definition
 * reads its scalar-role parameters. `depth` is 0 outside, 1 inside, and 2 below
 * such a reduction or subscript, where only one value fits.
 *
 * `onRead` is called for every bare name and every array-valued `faq`. At depth
 * 1 the latter counts as applied only when an argument put it there: one the
 * body computes itself, over an array it reads whole, does not. `onAnonymous` is called for an
 * anonymous array (a `const` array literal, a `reshape` result) in a value
 * position inside an application, and for a `faq` over an inline interval
 * ({@link isIntervalProducer}) that an argument put there. An `index` base and every operand an op
 * consumes whole are array positions, not visited.
 */
function visit(
  expr: Expression,
  onRead: (read: Read) => void,
  onAnonymous: (node: ExpressionNode) => void,
  bound: ReadonlySet<string> = NONE,
  depth: 0 | 1 | 2 = 0,
  seen = new Map<ExpressionNode, Set<string>>(),
): void {
  if (typeof expr === 'string') {
    if (!bound.has(expr)) onRead({ operand: expr, applied: depth > 0 })
    return
  }
  const node = asNode(expr)
  if (node === undefined) return
  const here = depth === 0 && templateOrigin(node) !== undefined ? 1 : depth
  const key = context(bound, here)
  const visited = seen.get(node)
  if (visited?.has(key)) return
  if (visited) visited.add(key)
  else seen.set(node, new Set([key]))
  const produced = producerAxes(node)
  if (produced !== undefined) {
    onRead({ operand: produced, applied: here === 2 || (here === 1 && isArgumentArray(node)) })
  } else if (isIntervalProducer(node)) {
    if (here > 0 && isArgumentArray(node)) onAnonymous(node)
  } else if (node.op === 'index') {
    if (here > 0)
      for (const a of argsOf(node).slice(1)) visit(a, onRead, onAnonymous, bound, 2, seen)
  } else if (node.op === 'faq') {
    if (here > 0 && isReduction(node)) {
      const inner = boundBy(node, bound)
      for (const part of reductionParts(node)) visit(part, onRead, onAnonymous, inner, 2, seen)
    }
  } else if (node.op === 'const' || node.op === 'reshape') {
    const literal = Array.isArray((node as { value?: unknown }).value)
    if (here > 0 && (node.op === 'reshape' || literal)) onAnonymous(node)
  } else if (isElementwiseNode(node)) {
    argsOf(node).forEach((a, i) =>
      visit(a, onRead, onAnonymous, bound, here || (bareApplication(node, i) ? 1 : 0), seen),
    )
  }
}

/**
 * The shape of each variable of `shapeOf` that an application's argument
 * `binding` reads in a value position.
 */
export function shapedReads(
  binding: Expression,
  shapeOf: (name: string) => string[] | undefined,
): string[][] {
  const found: string[][] = []
  visit(
    binding,
    ({ operand }) => {
      const shape = typeof operand === 'string' ? shapeOf(operand) : undefined
      if (shape !== undefined && shape.length > 0) found.push(shape)
    },
    () => {},
    NONE,
    1,
  )
  return found
}

/** The reads of `expr`, itself the bare expansion of an application when `origin` is given. */
function readsOf(expr: Expression, origin: TemplateOrigin | undefined): Read[] {
  const out: Read[] = []
  visit(
    expr,
    (read) => out.push(read),
    (node) => {
      throw new ElementwiseLiftRefusal(`an application reads an anonymous array (\`${node.op}\`)`)
    },
    NONE,
    origin === undefined ? 0 : 1,
  )
  return out
}

function axesOf(operand: Operand, shapes: Shapes): string[] {
  return typeof operand === 'string' ? (shapes.get(operand) ?? []) : operand
}

/**
 * The union of the operands' index sets in order of first appearance (esm-spec
 * §4.3.4, "An undeclared result takes the union"). The one operand shape there is
 * keeps an index set it repeats.
 */
function unionAxes(reads: readonly Read[], shapes: Shapes): string[] {
  const found = reads.map((r) => axesOf(r.operand, shapes)).filter((axes) => axes.length > 0)
  const [first] = found
  if (first !== undefined && found.every((axes) => axes.join('\0') === first.join('\0'))) {
    return [...first]
  }
  return [...new Set(found.flat())]
}

/**
 * `_p0 … _p{n-1}`, each with one more `_` prefixed until none is a name `exprs`
 * read or bind in any field (esm-spec §9.6.11): a variable, a loop symbol, a
 * `ranges` key, an `of` parent, an `integral`'s `var`, a `wrt` or a `dim`.
 */
export function freshLoops(exprs: readonly Expression[], n: number): string[] {
  const used = new Set<string>()
  const seen = new Set<ExpressionNode>()
  const collect = (expr: Expression): Expression => {
    if (typeof expr === 'string') used.add(expr)
    const node = asNode(expr)
    if (node === undefined || seen.has(node)) return expr
    seen.add(node)
    for (const symbol of outputSymbols(node)) used.add(symbol)
    for (const [symbol, spec] of Object.entries(rangesOf(node))) {
      used.add(symbol)
      for (const parent of (spec as { of?: string[] } | null)?.of ?? []) used.add(parent)
    }
    const { wrt, dim, var: integrated } = node as { wrt?: unknown; dim?: unknown; var?: unknown }
    for (const name of [wrt, dim, integrated]) if (typeof name === 'string') used.add(name)
    mapChildren(node, (child) => collect(child as Expression))
    return expr
  }
  exprs.forEach(collect)
  let prefix = '_p'
  for (;;) {
    const loops = Array.from({ length: n }, (_, d) => `${prefix}${d}`)
    if (!loops.some((loop) => used.has(loop))) return loops
    prefix = `_${prefix}`
  }
}

/**
 * `rhs` lifted over `axes`: a `faq` over them of `rhs` read at the cell. `origin`
 * is as for {@link readsOf}.
 */
function liftOver(
  rhs: Expression,
  axes: string[],
  shapes: Shapes,
  origin: TemplateOrigin | undefined,
): ExpressionNode {
  if (new Set(axes).size !== axes.length) {
    throw new ElementwiseLiftRefusal(`the result names one index set twice: ${axes.join(', ')}`)
  }
  const loops = freshLoops([rhs], axes.length)

  const loopsOf = (shape: readonly string[]): string[] =>
    shape.map((axis, d) => {
      const at = axes.indexOf(axis)
      if (at < 0 || shape.indexOf(axis) < d) {
        throw new ElementwiseLiftRefusal(`an operand is not read once on index set '${axis}'`)
      }
      return loops[at]!
    })

  const gather = (array: Expression, shape: string[]): ExpressionNode =>
    ({ op: 'index', args: [array, ...loopsOf(shape)] }) as ExpressionNode

  // An unread parameter's dropped binding is read at the cell like every
  // scalar-role one, so its index sets must be among the result's.
  const checkDead = (of: TemplateOrigin | undefined): void => of?.dead.forEach(loopsOf)

  const memo = new Map<ExpressionNode, Map<string, Expression>>()
  const read = (expr: Expression, bound: ReadonlySet<string>, inside: boolean): Expression => {
    if (typeof expr === 'string') {
      const shape = bound.has(expr) ? undefined : shapes.get(expr)
      return shape === undefined ? expr : gather(expr, shape)
    }
    const node = asNode(expr)
    if (node === undefined) return expr
    const key = context(bound, Number(inside))
    let results = memo.get(node)
    if (!results) memo.set(node, (results = new Map()))
    const known = results.get(key)
    if (known !== undefined) return known
    const result = rewrite(node, bound, inside)
    results.set(key, result)
    return result
  }

  const rewrite = (
    node: ExpressionNode,
    bound: ReadonlySet<string>,
    inside: boolean,
  ): Expression => {
    const origin = templateOrigin(node)
    const applied = inside || origin !== undefined
    checkDead(origin)

    const produced = producerAxes(node)
    if (produced !== undefined) return gather(node, produced)
    if (node.op === 'index') {
      if (!applied) return node
      const [base, ...subscripts] = argsOf(node)
      return {
        ...node,
        args: [base, ...subscripts.map((a) => read(a, bound, true))],
      } as ExpressionNode
    }
    if (node.op === 'faq') {
      if (!applied || !isReduction(node)) return node
      const inner = boundBy(node, bound)
      const { expr: body, filter } = node as { expr?: Expression; filter?: Expression }
      return {
        ...node,
        ...(body === undefined ? {} : { expr: read(body, inner, true) }),
        ...(filter === undefined ? {} : { filter: read(filter, inner, true) }),
      } as ExpressionNode
    }
    if (!isElementwiseNode(node)) return node
    const args = argsOf(node).map((a, i) => {
      checkDead(bareApplication(node, i))
      return read(a, bound, applied)
    })
    return { ...node, args } as ExpressionNode
  }

  checkDead(origin)
  return {
    op: 'faq',
    args: [],
    output_idx: loops,
    ranges: Object.fromEntries(loops.map((loop, d) => [loop, { from: axes[d]! }])),
    expr: read(rhs, NONE, false),
  } as unknown as ExpressionNode
}

/**
 * Give each name of `defs` whose definition reads an array the union of what it
 * reads (esm-spec §4.3.4), each after every definition it reads. On a cycle of
 * definitions the one that closes it is read as unshaped.
 */
function inferShapes(shapes: Map<string, string[]>, defs: ReadonlyMap<string, Read[]>): void {
  const done = new Set<string>()
  const resolve = (name: string): void => {
    const reads = defs.get(name)
    if (reads === undefined || done.has(name)) return
    done.add(name)
    for (const { operand } of reads) if (typeof operand === 'string') resolve(operand)
    const axes = unionAxes(reads, shapes)
    if (axes.length > 0) shapes.set(name, axes)
  }
  for (const name of defs.keys()) resolve(name)
}

/**
 * Flatten's last step (esm-spec §9.6.11, "A flattened system keeps its
 * applications' meaning on the wire"): write the lift into the equations and
 * field initial conditions. No declaration changes: a variable declared without
 * a `shape` keeps none, and one declared `shape: []` is a scalar whose equation
 * is never lifted. A lifted equation's contributions collapse into the one
 * `faq`, their origins united. When the lift refuses any right-hand side, every
 * equation is left as written, for a build to refuse with
 * `array_shape_mismatch`.
 */
export function liftElementwiseApplications(flat: FlattenedSystem): void {
  const declared = new Map<string, FlattenedVariable>()
  for (const group of [flat.parameters, flat.stateVariables, flat.observedVariables]) {
    for (const [name, v] of Object.entries(group)) declared.set(name, v)
  }
  const shapes = new Map<string, string[]>()
  for (const [name, { shape }] of declared) {
    if (shape !== undefined && shape.length > 0) shapes.set(name, [...shape])
  }

  let equations: FlattenedEquation[]
  let ics: Expression[]
  try {
    const reads = flat.equations.map((eq) => readsOf(eq.rhs, bareApplication(eq, 'rhs')))
    const icReads = flat.fieldIcs.map((ic) => readsOf(ic.expr, bareApplication(ic, 'expr')))
    const defs = new Map<string, Read[]>()
    flat.equations.forEach((eq, i) => {
      if (typeof eq.lhs !== 'string' || defs.has(eq.lhs)) return
      if (declared.get(eq.lhs)?.shape === undefined) defs.set(eq.lhs, reads[i]!)
    })
    inferShapes(shapes, defs)
    const isElementwise = (of: readonly Read[]): boolean =>
      of.some((r) => r.applied && axesOf(r.operand, shapes).length > 0)

    equations = flat.equations.map((eq, i) => {
      if (!isElementwise(reads[i]!)) return eq
      // A state takes no shape from its derivative here: that is the pointwise
      // lift's.
      const state = structuralDerivativeTarget(eq.lhs)
      const axes =
        typeof eq.lhs === 'string'
          ? (declared.get(eq.lhs)?.shape ?? unionAxes(reads[i]!, shapes))
          : state !== undefined && declared.get(state)?.shape
      if (!axes || axes.length === 0) return eq
      const rhs = liftOver(eq.rhs, [...axes], shapes, bareApplication(eq, 'rhs'))
      return { ...eq, rhs, contributions: [{ expr: rhs, origins: unionOrigins(eq.contributions) }] }
    })
    ics = flat.fieldIcs.map((ic, i) => {
      const axes = declared.get(ic.state)?.shape ?? []
      return axes.length > 0 && isElementwise(icReads[i]!)
        ? liftOver(ic.expr, [...axes], shapes, bareApplication(ic, 'expr'))
        : ic.expr
    })
  } catch (error) {
    if (error instanceof ElementwiseLiftRefusal) return
    throw error
  }
  flat.equations = equations
  flat.fieldIcs.forEach((ic, i) => {
    ic.expr = ics[i]!
  })
}
