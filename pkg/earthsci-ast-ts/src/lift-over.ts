/** Lift an extracted mount component over the host's axes (esm-spec §4.7). */

import { ERROR_CODES } from './errors.js'
import { boundLoopSymbols, forEachChild, mapChildren } from './expression.js'
import { forEachExpressionScope } from './traverse.js'
import type { Expr, ExpressionNode, Model } from './types.js'
import { EsmMachineryError, expandDocument } from './lower-expression-templates.js'
import { deepClone, isObject, setOwn } from './object-utils.js'
import { isElementwiseNode, isScalarOperator } from './op-registry.js'
import { isIntLit, numericValue } from './numeric-literal.js'
import { foldMountContribution } from './template-imports.js'

type JsonObject = Record<string, unknown>
type Fail = (message: string) => never

const faqBodyFields = ['expr', 'filter', 'key']
const expressionFields = ['args', ...faqBodyFields, 'lower', 'upper']
const wholeArrayOps = new Set(['reshape', 'transpose', 'concat'])
const scopeFields = new Set(['op', 'wrt', 'var', 'ranges', 'output_idx'])

function record(value: unknown): JsonObject {
  return isObject(value) ? value : {}
}

function array(value: unknown): unknown[] {
  return Array.isArray(value) ? value : []
}

function strings(value: unknown): string[] {
  return array(value).filter((item): item is string => typeof item === 'string')
}

function isArrayFaq(value: unknown): value is JsonObject {
  return isObject(value) && value.op === 'faq' && array(value.output_idx).length > 0
}

function integer(value: unknown): number | undefined {
  return (typeof value === 'number' && Number.isInteger(value)) || isIntLit(value)
    ? numericValue(value)
    : undefined
}

function readAxes(edge: { lift_over?: unknown }, location: string): string[] | undefined {
  if (!Object.hasOwn(edge, 'lift_over')) return undefined
  const raw = edge.lift_over
  if (
    !Array.isArray(raw) ||
    raw.length === 0 ||
    Array.from(raw).some((axis) => typeof axis !== 'string' || axis.length === 0) ||
    new Set(raw).size !== raw.length
  ) {
    throw new EsmMachineryError(
      ERROR_CODES.LIFT_OVER_INVALID,
      `${location}: lift_over must be a non-empty array of distinct index-set names`,
    )
  }
  return raw as string[]
}

/** Report malformed mount axes with the §4.7 diagnostic before schema validation. */
export function checkLiftOverEdges(document: unknown): void {
  const walk = (block: unknown, path: string, inlineField: string): void => {
    for (const [name, component] of Object.entries(record(block))) {
      if (!isObject(component)) continue
      const location = `${path}.${name}`
      if (typeof component.ref === 'string' && component[inlineField] === undefined) {
        readAxes(component, location)
      }
      walk(component.subsystems, `${location}.subsystems`, inlineField)
    }
  }
  const root = record(document)
  walk(root.models, 'models', 'variables')
  walk(root.reaction_systems, 'reaction_systems', 'species')
}

/** The top-level models that are mount edges carrying `lift_over`. */
export function liftedModels(models: unknown): Set<string> {
  return new Set(
    Object.entries(record(models))
      .filter(
        ([, edge]) =>
          isObject(edge) && typeof edge.ref === 'string' && Object.hasOwn(edge, 'lift_over'),
      )
      .map(([name]) => name),
  )
}

/**
 * Refuse a lifted component that reads another lifted one by name (esm-spec
 * §4.7 "Sibling reads"). The rewrite sees one component, so it would leave the
 * read on the subscripts of one column, which name no element of the lifted
 * variable.
 */
function refuseLiftedReads(
  component: JsonObject,
  lifted: ReadonlySet<string>,
  location: string,
  selfName?: string,
): void {
  if (lifted.size === 0) return
  const visit = (system: JsonObject): void => {
    const own = record(system.subsystems)
    const walk = (value: unknown): void => {
      if (typeof value === 'string') {
        const dot = value.indexOf('.')
        if (dot < 0 || /\s/.test(value)) return
        const other = value.slice(0, dot)
        if (other !== selfName && lifted.has(other) && !Object.hasOwn(own, other)) {
          throw new EsmMachineryError(
            ERROR_CODES.LIFT_OVER_UNSUPPORTED,
            `${location}: lift_over cannot read '${value}' of the lifted sibling '${other}' by name; map it to a parameter with a variable_map`,
          )
        }
      } else if (isObject(value) && typeof value.op === 'string') {
        forEachChild(value as unknown as ExpressionNode, walk)
        for (const join of array(value.join).map(record)) {
          for (const pair of array(join.on)) array(pair).forEach(walk)
          const gate = record(join.overlap)
          array(gate.src_env).forEach(walk)
          array(gate.tgt_env).forEach(walk)
        }
      }
    }
    forEachExpressionScope(system as unknown as Model, '', (scope) => {
      for (const { expr, path } of scope) if (!path.startsWith('/tests/')) walk(expr)
    })
    for (const raw of Object.values(record(system.variables))) {
      const variable = record(raw)
      walk(variable.lb)
      walk(variable.ub)
      for (const update of Array.isArray(variable.update) ? variable.update : [variable.update]) {
        const rule = record(update)
        walk(rule.when)
        walk(rule.expression)
        const handler = record(rule.handler)
        array(handler.read_vars).forEach(walk)
        array(handler.read_params).forEach(walk)
        const conversion = record(rule.from).unit_conversion
        if (isObject(conversion)) walk(conversion)
      }
    }
    for (const reaction of array(system.reactions).map(record)) walk(reaction.rate)
    for (const child of Object.values(own)) visit(record(child))
  }
  visit(component)
}

/**
 * Refuse a lifted component that reads the bare array of a component that is
 * not lifted (esm-spec §4.7 "Sibling reads"): it would stand whole in an
 * equation for one element. `applyMountLiftOver` refuses a read of a lifted one.
 */
export function refuseSiblingReads(modelBlock: unknown, lifted: ReadonlySet<string>): void {
  const models = record(modelBlock)
  const shapes = new Map<string, ComponentShapes>()
  for (const name of lifted) {
    const component = record(models[name])
    const own = record(component.subsystems)
    const split = (read: string): [string, string] | undefined => {
      const dot = read.indexOf('.')
      const other = read.slice(0, dot)
      if (dot < 0 || /\s/.test(read) || other === name || Object.hasOwn(own, other))
        return undefined
      return [other, read.slice(dot + 1)]
    }
    const fail = (message: string): never => {
      throw new EsmMachineryError(
        ERROR_CODES.LIFT_OVER_UNSUPPORTED,
        `models.${name}: lift_over cannot read ${message}`,
      )
    }
    for (const { equation } of new ComponentShapes(component, {}).equations) {
      for (const read of bareReads(equation.rhs, false)) {
        const [other, variable] = split(read) ?? []
        if (other === undefined || variable === undefined || !isObject(models[other])) continue
        let table = shapes.get(other)
        if (table === undefined) {
          table = new ComponentShapes(models[other], {})
          shapes.set(other, table)
        }
        if (table.shapes.get(variable)?.length) {
          fail(
            `the whole array '${read}' by its bare name; read it through index, or map it to a parameter with a variable_map`,
          )
        }
      }
    }
  }
}

/**
 * The names an equation for one element reads without a subscript. `whole` says
 * that the operator around `value` reads it as an array.
 */
function* bareReads(value: unknown, whole: boolean): Generator<string> {
  if (typeof value === 'string') {
    if (!whole) yield value
  } else if (isObject(value) && typeof value.op === 'string') {
    if (value.op === 'faq') {
      for (const field of faqBodyFields) yield* bareReads(value[field], false)
    } else if (value.op === 'makearray') {
      for (const item of array(value.values)) yield* bareReads(item, whole)
    } else {
      const elementwise = value.op === 'broadcast' || isScalarOperator(value.op)
      for (const [position, arg] of array(value.args).entries()) {
        yield* bareReads(arg, value.op === 'index' ? position === 0 : whole || !elementwise)
      }
    }
  }
}

function isConstArray(value: unknown): boolean {
  return isObject(value) && value.op === 'const' && Array.isArray(value.value)
}

function variableKey(path: readonly string[], name: string): string {
  return [...path, name].join('.')
}

interface EquationSite {
  path: string[]
  equation: JsonObject
}

/**
 * How an operator model's equations are read for one state (esm-spec §6.4, "Axes
 * of `_var`"): the axes of each name that has some of the `lift` axes, in the
 * order its array has them. Every other name is read on its own axes.
 */
interface Placement {
  stored: ReadonlyMap<string, string[]>
  lift: string[]
  /** Those another component declares, whose gathers stand as authored. */
  foreign: ReadonlySet<string>
  placeholderRank: number | undefined
}

export class ComponentShapes {
  readonly shapes = new Map<string, string[] | undefined>()
  readonly equations: EquationSite[] = []

  constructor(
    component: JsonObject,
    readonly indexSets: JsonObject,
    readonly placement?: Placement,
  ) {
    this.collect(component, [])
    const definitions = new Set<string>()
    for (const { path, equation } of this.equations) {
      const target = lhsTarget(equation.lhs, equation.rhs)
      const key = target && this.resolve(path, target.name)
      if (key !== undefined) definitions.add(key)
    }
    for (const [key, shape] of this.shapes) {
      if (shape === undefined && !definitions.has(key)) this.shapes.set(key, [])
    }
    this.infer()
  }

  resolve(path: readonly string[], name: string): string | undefined {
    for (let i = path.length; i >= 0; i--) {
      const key = variableKey(path.slice(0, i), name)
      if (this.shapes.has(key)) return key
    }
    return undefined
  }

  /**
   * One item for each axis of `key`'s lifted array, in its order, from one for
   * each lift axis and one for each axis `key` has in the component. A mounted
   * component has the lift axes in front of every variable.
   */
  place(key: string, lifted: unknown[], own: unknown[], fail: Fail): unknown[] {
    if (this.placement === undefined) return [...lifted, ...own]
    const axes = this.placement.stored.get(key)
    if (axes === undefined) return own
    const shape = this.shapes.get(key) ?? []
    if (own.length !== shape.length) {
      fail(`'${key}' has the axes [${shape.join(', ')}] here, and is read with ${own.length}`)
    }
    const mine = shape.map((axis, i) => ({ axis, item: own[i] }))
    return axes.map((axis) => {
      const added = this.placement!.lift.indexOf(axis)
      if (added >= 0) return lifted[added]
      // An index set that stands twice is taken in order.
      const at = mine.findIndex((slot) => slot.axis === axis)
      return mine.splice(at, 1)[0]!.item
    })
  }

  private collect(system: JsonObject, path: string[]): void {
    // `_var` has the shape its declaration gives it (esm-spec §6.4).
    const placeholder = record(system.placeholder).shape
    if (Array.isArray(placeholder)) {
      this.shapes.set(variableKey(path, '_var'), strings(placeholder))
    }
    for (const [name, declaration] of Object.entries(record(system.variables))) {
      const shape = record(declaration).shape
      this.shapes.set(variableKey(path, name), Array.isArray(shape) ? strings(shape) : undefined)
    }
    for (const [name, declaration] of Object.entries(record(system.species))) {
      const shape = record(declaration).shape
      this.shapes.set(variableKey(path, name), Array.isArray(shape) ? strings(shape) : undefined)
    }
    for (const equation of array(system.equations)) {
      if (isObject(equation)) this.equations.push({ path, equation })
    }
    for (const [name, subsystem] of Object.entries(record(system.subsystems))) {
      if (isObject(subsystem)) this.collect(subsystem, [...path, name])
    }
  }

  private infer(): void {
    let changed: boolean
    do {
      changed = false
      for (const { path, equation } of this.equations) {
        const target = lhsTarget(equation.lhs, equation.rhs)
        const key = target && this.resolve(path, target.name)
        if (key === undefined || this.shapes.get(key) !== undefined || target?.kind === 'ic') {
          continue
        }
        const axes = new Set<string>()
        if (this.collectSpan(equation.rhs, path, axes)) {
          this.shapes.set(key, [...axes])
          changed = true
        }
      }
    } while (changed)
    // A declaration without an array-valued definition is scalar.
    for (const [key, shape] of this.shapes) {
      if (shape === undefined) this.shapes.set(key, [])
    }
  }

  private collectSpan(expression: unknown, path: string[], axes: Set<string>): boolean {
    if (typeof expression === 'string') {
      const key = this.resolve(path, expression)
      if (key === undefined) return true
      const shape = this.shapes.get(key)
      if (shape === undefined) return false
      for (const axis of shape) axes.add(axis)
    } else if (isObject(expression)) {
      if (expression.op === 'faq') {
        for (const symbol of strings(expression.output_idx)) {
          const axis = rangeAxis(expression, symbol)
          if (axis === undefined) return false
          axes.add(axis)
        }
      } else if (
        typeof expression.op === 'string' &&
        isElementwiseNode({
          op: expression.op,
          fn: typeof expression.fn === 'string' ? expression.fn : undefined,
        })
      ) {
        return array(expression.args).every((arg) => this.collectSpan(arg, path, axes))
      }
    }
    return true
  }
}

function lhsTarget(
  lhs: unknown,
  rhs: unknown,
): { name: string; kind: 'name' | 'indexed' | 'D' | 'ic' } | undefined {
  if (typeof lhs === 'string') return { name: lhs, kind: 'name' }
  if (!isObject(lhs)) return undefined
  const args = array(lhs.args)
  const name = args[0]
  if (lhs.op === 'index' && typeof name === 'string' && args.length > 1) {
    const outputs = array(record(rhs).output_idx)
    if (
      record(rhs).op === 'faq' &&
      outputs.length === args.length - 1 &&
      outputs.every((symbol, i) => typeof symbol === 'string' && symbol === args[i + 1])
    )
      return { name, kind: 'indexed' }
  }
  if (args.length !== 1 || typeof name !== 'string') return undefined
  if (lhs.op === 'ic') return { name, kind: 'ic' }
  if (lhs.op === 'D' && (lhs.wrt === undefined || lhs.wrt === 't')) return { name, kind: 'D' }
  return undefined
}

function rangeAxis(faq: JsonObject, symbol: string): string | undefined {
  const from = record(record(faq.ranges)[symbol]).from
  return typeof from === 'string' ? from : undefined
}

function collectNames(value: unknown, names: Set<string>): void {
  if (typeof value === 'string') names.add(value)
  else if (Array.isArray(value)) {
    for (const item of value) collectNames(item, names)
  } else if (isObject(value)) {
    for (const symbol of boundLoopSymbols(value)) names.add(symbol)
    for (const item of Object.values(value)) collectNames(item, names)
  }
}

/**
 * The axes of a `makearray` region an array-valued region value with `rank`
 * output dimensions covers (esm-spec §4.3.2: "an array-valued expression
 * must match the region's shape (excluding singleton dimensions)"): every
 * axis in order at the region's rank, else the region's non-singleton axes in
 * order, one per dimension. The rule the Julia and Python evaluators place a
 * value by; this binding has no evaluator of its own.
 */
function regionValueAxes(rank: number, singleton: boolean[]): number[] {
  if (rank === singleton.length) return singleton.map((_, d) => d)
  const free = singleton.flatMap((s, d) => (s ? [] : [d]))
  if (rank > singleton.length) {
    throw new Error(
      `an array region value of rank ${rank} fills a region of rank ${singleton.length} ` +
        "(§4.3.2: it must match the region's shape, singleton axes excluded)",
    )
  }
  if (rank !== free.length) {
    throw new Error(
      `an array region value of rank ${rank} fills a region of rank ${singleton.length} ` +
        `with ${free.length} non-singleton axes (§4.3.2: a value of lower rank covers ` +
        "exactly the region's non-singleton axes)",
    )
  }
  return free
}

/**
 * A `faq` region value of a `makearray` region (one bound pair per axis of
 * the variable), with one named output loop per axis ([`regionValueAxes`]).
 * An axis a named output loop covers keeps it; any other axis (a literal
 * output index, or a singleton axis the value leaves out) gets a fresh loop
 * over the region's one position there, so the value is read at the cell on
 * every axis (§4.7, item 2) and its box is the region's.
 */
function coverRegion(faq: JsonObject, region: unknown[], fresh: string[], fail: Fail): JsonObject {
  let slots = array(faq.output_idx)
  const bounds = region.map((dim) => array(dim).map(integer))
  const singleton = bounds.map(([lo, hi]) => lo !== undefined && lo === hi)
  if (
    slots.length !== region.length ||
    slots.some((slot, d) => typeof slot !== 'string' && !singleton[d])
  ) {
    // Keep squeezed placement when the authored slots do not fit.
    slots = strings(slots)
  }
  let covered: number[] = []
  try {
    covered = regionValueAxes(slots.length, singleton)
  } catch (error) {
    fail((error as Error).message)
  }
  const ranges: JsonObject = { ...record(faq.ranges) }
  const output: string[] = []
  for (const [d, dim] of region.entries()) {
    const slot = slots[covered.indexOf(d)]
    if (typeof slot === 'string') {
      output.push(slot)
      continue
    }
    if (!singleton[d]) {
      fail(
        `a literal output index fills axis ${d + 1} of a region of more than one element there (§4.3.2)`,
      )
    }
    ranges[fresh[d]] = dim
    output.push(fresh[d])
  }
  return { ...faq, output_idx: output, ranges }
}

function freshLoops(used: ReadonlySet<string>, count: number): string[] {
  let prefix = '_p'
  for (;;) {
    const symbols = Array.from({ length: count }, (_, i) => `${prefix}${i}`)
    if (symbols.every((symbol) => !used.has(symbol))) return symbols
    prefix = `_${prefix}`
  }
}

function rangesFor(symbols: string[], axes: string[]): JsonObject {
  return Object.fromEntries(symbols.map((symbol, i) => [symbol, { from: axes[i] }]))
}

function node(op: string, ...args: unknown[]): JsonObject {
  return { op, args }
}

function addOffset(coordinate: unknown, offset: number): unknown {
  return offset === 0 ? coordinate : node('+', coordinate, offset)
}

function query(output_idx: string[], ranges: JsonObject, expr: unknown): JsonObject {
  return { op: 'faq', args: [], output_idx, ranges, expr }
}

function remapRangeParents(
  range: unknown,
  values: ReadonlyMap<string, unknown>,
  indexSets: JsonObject = {},
  fail?: Fail,
): unknown {
  if (Array.isArray(range)) return range.map((bound) => substituteLoops(bound as Expr, values))
  if (!isObject(range)) return range
  const decl = typeof range.from === 'string' ? record(indexSets[range.from]) : {}
  const parents = Array.isArray(range.of) ? range.of : decl.kind === 'ragged' ? array(decl.of) : []
  const mapped = parents.map((symbol: unknown) => {
    const target = typeof symbol === 'string' ? values.get(symbol) : undefined
    if (target === undefined || typeof target === 'string') return target ?? symbol
    if (fail !== undefined) fail('a dependent range parent must resolve to a loop name')
    return symbol
  })
  return mapped.some((symbol, i) => symbol !== parents[i]) ? { ...range, of: mapped } : range
}

/** Substitute only uses of loop symbols, respecting binders of nested nodes. */
function substituteLoops(value: Expr, values: ReadonlyMap<string, unknown>): Expr {
  if (typeof value === 'string') return (values.get(value) as Expr | undefined) ?? value
  if (!isObject(value) || typeof value.op !== 'string' || values.size === 0) return value
  const inner = new Map(values)
  for (const symbol of boundLoopSymbols(value)) inner.delete(symbol)
  if (inner.size === 0) return value
  const out = mapChildren(value as ExpressionNode, (child) => substituteLoops(child, inner))
  if (isObject(value.ranges)) {
    out.ranges = Object.fromEntries(
      Object.entries(value.ranges).map(([symbol, range]) => [
        symbol,
        remapRangeParents(range, inner),
      ]),
    ) as ExpressionNode['ranges']
  }
  return out
}

/** Freshen an output symbol if a nested binder could capture a per-cell read. */
function freshenFaqOutputs(faq: JsonObject, fresh: string[]): JsonObject {
  const outputs = strings(faq.output_idx)
  const nested = new Set<string>()
  const visit = (value: Expr): void => {
    if (!isObject(value) || typeof value.op !== 'string') return
    for (const symbol of boundLoopSymbols(value)) nested.add(symbol)
    forEachChild(value as ExpressionNode, visit)
  }
  forEachChild(faq as ExpressionNode, visit)

  const renames = new Map<string, string>()
  for (const [i, symbol] of outputs.entries()) {
    if (nested.has(symbol)) renames.set(symbol, fresh[i])
  }
  if (renames.size === 0) return faq

  const rename = (value: unknown): unknown =>
    typeof value === 'string' ? (renames.get(value) ?? value) : value
  const out: JsonObject = mapChildren(faq as ExpressionNode, (child) =>
    substituteLoops(child, renames),
  )
  out.output_idx = outputs.map(rename)
  out.ranges = Object.fromEntries(
    Object.entries(record(faq.ranges)).map(([symbol, range]) => [
      renames.get(symbol) ?? symbol,
      remapRangeParents(range, renames),
    ]),
  )
  // Join clauses refer to this query's binders in structural name positions.
  if (Array.isArray(faq.join)) {
    out.join = faq.join.map((clause: unknown) => {
      if (!isObject(clause)) return clause
      const renamed = { ...clause }
      if (Array.isArray(clause.syms)) renamed.syms = clause.syms.map(rename)
      if (Array.isArray(clause.on)) {
        renamed.on = clause.on.map((pair) => (Array.isArray(pair) ? pair.map(rename) : pair))
      }
      if (isObject(clause.overlap)) {
        const overlap = { ...clause.overlap }
        for (const field of ['src_env', 'tgt_env']) {
          if (Array.isArray(overlap[field])) overlap[field] = overlap[field].map(rename)
        }
        renamed.overlap = overlap
      }
      return renamed
    })
  }
  return out
}

/** Read an equation or a region value at one cell of the lift axes. */
/** A component variable read as an array at the cell (`Cell.readArray`). */
class ColumnVariable {
  constructor(readonly name: string) {}
}

class Cell {
  private readonly at: Map<string, string>

  constructor(
    private readonly table: ComponentShapes,
    private readonly path: string[],
    private readonly lift: string[],
    private readonly own: string[],
    ownAxes: string[],
    private readonly fail: Fail,
    private readonly outputFaq?: JsonObject,
  ) {
    this.at = new Map(ownAxes.map((axis, i) => [axis, own[i]]))
  }

  private componentVariable(value: unknown, bound: ReadonlySet<string>): string | undefined {
    return typeof value === 'string' && !bound.has(value)
      ? this.table.resolve(this.path, value)
      : undefined
  }

  private readsComponent(value: unknown, bound: ReadonlySet<string>): boolean {
    if (typeof value === 'string') return this.componentVariable(value, bound) !== undefined
    if (Array.isArray(value)) return value.some((item) => this.readsComponent(item, bound))
    if (!isObject(value)) return false
    const inner = new Set([...bound, ...boundLoopSymbols(value)])
    return Object.entries(value).some(
      ([key, item]) => !scopeFields.has(key) && this.readsComponent(item, inner),
    )
  }

  /** The read of `name` at the cell and at `own`. */
  private readAt(name: string, bound: ReadonlySet<string>, own: unknown[]): unknown {
    const key = this.componentVariable(name, bound)!
    const subscripts = this.table.place(key, this.lift, own, this.fail)
    return subscripts.length > 0 ? node('index', name, ...subscripts) : name
  }

  rewrite(value: unknown, bound: ReadonlySet<string> = new Set(this.own)): unknown {
    if (typeof value === 'string') {
      const key = this.componentVariable(value, bound)
      if (key === undefined) return value
      const subscripts = (this.table.shapes.get(key) ?? []).map(
        (axis) =>
          this.at.get(axis) ?? this.fail(`'${value}' requires a result loop over '${axis}'`),
      )
      return this.readAt(value, bound, subscripts)
    }
    if (Array.isArray(value)) return value.map((item) => this.rewrite(item, bound))
    if (!isObject(value) || typeof value.op !== 'string') return value
    if (value.op === 'faq') return this.nestedFaq(value, bound)
    if (value.op === 'makearray') return this.nestedMakearray(value, bound)
    if (value.op === 'apply_operator') this.fail('a definition reference survived expansion')
    if (wholeArrayOps.has(value.op)) {
      if (this.readsComponent(value, bound)) {
        this.fail(`'${value.op}' consumes a whole array of the component`)
      }
      return value
    }
    if (value.op === 'index') {
      const [base, ...subscripts] = array(value.args)
      if (base === undefined) return value
      const distributed = this.distributeIndex(base, subscripts, bound)
      if (distributed !== undefined) return this.rewrite(distributed, bound)
      const rewritten = subscripts.map((subscript) => this.rewrite(subscript, bound))
      // esm-spec §4.7 item 2: `index(E, s…)` at the cell is `E` with this
      // cell's inputs, indexed on `E`'s own axes. A component variable keeps
      // the direct form `index(v, q…, s…)`.
      const read = this.readArray(base, bound)
      if (!(read instanceof ColumnVariable)) return { ...value, args: [read, ...rewritten] }
      if (this.table.placement?.foreign.has(read.name)) {
        return { ...value, args: [read.name, ...rewritten] }
      }
      const key = this.componentVariable(read.name, bound)!
      if (key === '_var' && rewritten.length === this.table.placement?.placeholderRank) {
        for (const axis of this.table.shapes.get(key)!.slice(rewritten.length)) {
          rewritten.push(
            this.at.get(axis) ?? this.fail(`'_var' requires a result loop over '${axis}'`),
          )
        }
      }
      return {
        ...value,
        args: [read.name, ...this.table.place(key, this.lift, rewritten, this.fail)],
      }
    }
    if (isConstArray(value)) {
      this.fail(
        'cannot read an array constant in a value position per cell: the lifted equation computes one element and nothing says which',
      )
    }
    const symbols = boundLoopSymbols(value)
    const inner = symbols.length > 0 ? new Set([...bound, ...symbols]) : bound
    // An elementwise operator reads its operand at the cell; any other
    // operator says itself how it reads an array.
    const op = String(value.op)
    if (op !== 'broadcast' && !isScalarOperator(op) && Array.isArray(value.args)) {
      const fields = expressionFields.filter((field) => field !== 'args')
      return {
        ...this.rewriteFields(value, fields, inner),
        args: value.args.map((arg) => (isConstArray(arg) ? arg : this.rewrite(arg, inner))),
      }
    }
    return this.rewriteFields(value, expressionFields, inner)
  }

  /**
   * `index(op(x…), s…)` for an elementwise `op` whose every array operand has
   * the rank of the subscripts: `op(index(x, s…)…)`, each scalar operand as
   * written, so each element is the column's own arithmetic. `undefined` for
   * any other base, which is read as an array at the cell.
   */
  private distributeIndex(
    base: unknown,
    subscripts: unknown[],
    bound: ReadonlySet<string>,
  ): ExpressionNode | undefined {
    if (!isObject(base) || typeof base.op !== 'string' || subscripts.length === 0) return undefined
    if (!isElementwiseNode({ op: base.op })) return undefined
    if (!this.readsComponent(base, bound)) return undefined
    // Read operand by operand only where that keeps the operation's meaning:
    // every array operand a component variable over the same interval index
    // sets, one per subscript, and each subscript on its axis (the cell's own
    // loop over it, or an integer literal on it). Otherwise an operand over
    // other sets aligns by name, a singleton broadcasts, or a subscript off
    // the axes reads the computed array's zero ghost (esm-spec §4.3.3,
    // §4.3.4), and the base is read as an array at the cell.
    const frame: { axes?: string[] } = {}
    if (!this.pointwiseFrame(base, bound, frame)) return undefined
    const axes = frame.axes
    if (axes === undefined || axes.length !== subscripts.length) return undefined
    const onAxis = axes.every((axis, d) => {
      const decl = record(this.table.indexSets[axis])
      if (decl.kind !== 'interval') return false
      const s = subscripts[d]
      if (typeof s === 'string') {
        if (this.at.get(axis) !== s) return false
        if (this.outputFaq === undefined || rangeAxis(this.outputFaq, s) === axis) return true
        const bounds = array(record(this.outputFaq.ranges)[s])
        if (bounds.length !== 2 && bounds.length !== 3) return false
        const start = integer(bounds[0])
        const stop = integer(bounds[bounds.length - 1])
        const step = bounds.length === 3 ? integer(bounds[1]) : 1
        if (
          start === undefined ||
          stop === undefined ||
          step === undefined ||
          step === 0 ||
          typeof decl.size !== 'number'
        )
          return false
        const steps = Math.floor((stop - start) / step)
        if (steps < 0) return false
        const last = start + steps * step
        return Math.min(start, last) >= 1 && Math.max(start, last) <= decl.size
      }
      return (
        typeof s === 'number' &&
        Number.isInteger(s) &&
        typeof decl.size === 'number' &&
        s >= 1 &&
        s <= decl.size
      )
    })
    if (!onAxis) return undefined
    return this.distributePointwise(base, subscripts, bound) as ExpressionNode
  }

  /** Whether `value` is elementwise with array leaves all component variables over one list of sets. */
  private pointwiseFrame(
    value: unknown,
    bound: ReadonlySet<string>,
    frame: { axes?: string[] },
  ): boolean {
    if (typeof value === 'string') {
      const key = this.componentVariable(value, bound)
      if (this.table.placement?.foreign.has(value)) return false
      const shape = key === undefined ? undefined : this.table.shapes.get(key)
      if (shape === undefined || shape.length === 0) return true
      if (frame.axes === undefined) frame.axes = shape
      return frame.axes.length === shape.length && frame.axes.every((a, i) => a === shape[i])
    }
    if (typeof value === 'number') return true
    if (!isObject(value) || typeof value.op !== 'string') return false
    if (!isElementwiseNode({ op: value.op })) return this.arrayRank(value, bound) === undefined
    return array(value.args).every((arg) => this.pointwiseFrame(arg, bound, frame))
  }

  /** `value` read operand by operand at `subscripts` ([`distributeIndex`]). */
  private distributePointwise(
    value: unknown,
    subscripts: unknown[],
    bound: ReadonlySet<string>,
  ): unknown {
    if (typeof value === 'string') {
      const key = this.componentVariable(value, bound)
      const shape = key === undefined ? undefined : this.table.shapes.get(key)
      return shape === undefined || shape.length === 0
        ? value
        : { op: 'index', args: [value, ...subscripts] }
    }
    if (!isObject(value) || typeof value.op !== 'string' || !isElementwiseNode({ op: value.op }))
      return value
    return {
      ...value,
      args: array(value.args).map((arg) => this.distributePointwise(arg, subscripts, bound)),
    }
  }

  /**
   * The rank of an array-valued expression over its own axes (`undefined` for
   * a scalar). An elementwise operation's is its operands' largest (§4.3.4
   * rule 2 pads the others).
   */
  private arrayRank(value: unknown, bound: ReadonlySet<string>): number | undefined {
    if (typeof value === 'string') {
      const key = this.componentVariable(value, bound)
      const shape = key === undefined ? undefined : this.table.shapes.get(key)
      return shape !== undefined && shape.length > 0 ? shape.length : undefined
    }
    if (!isObject(value) || typeof value.op !== 'string') return undefined
    const args = array(value.args)
    switch (value.op) {
      case 'faq':
        return array(value.output_idx).length || undefined
      case 'makearray': {
        const first = array(value.regions)[0]
        return first === undefined ? undefined : array(first).length
      }
      case 'index': {
        const rank = args.length > 0 ? this.arrayRank(args[0], bound) : undefined
        const rest = rank === undefined ? 0 : rank - (args.length - 1)
        return rest > 0 ? rest : undefined
      }
      case 'transpose':
      case 'concat':
        return args.length > 0 ? this.arrayRank(args[0], bound) : undefined
      case 'reshape':
        return array(value.shape).length || undefined
      case 'const':
      case 'D':
      case 'ic':
      case 'Pre':
      case 'apply_operator':
        return undefined
    }
    const ranks = args
      .map((arg) => this.arrayRank(arg, bound))
      .filter((rank): rank is number => rank !== undefined)
    return ranks.length > 0 ? Math.max(...ranks) : undefined
  }

  /**
   * An array-valued expression read as an array at the cell (§4.7 item 2):
   * the expression with this cell's inputs, over its own axes. A component
   * variable is a `ColumnVariable`, read by the caller at the lift
   * coordinates; an array-valued `faq` keeps its output loops with its body
   * read at the cell; a `makearray` keeps its regions with each value read at
   * the cell; any other operation keeps its op with each array operand read
   * the same way and each scalar one read at the cell. A `reshape`,
   * `transpose` or `concat` stays refused.
   */
  private readArray(value: unknown, bound: ReadonlySet<string>): unknown {
    if (typeof value === 'string') {
      return this.componentVariable(value, bound) !== undefined ? new ColumnVariable(value) : value
    }
    if (!isObject(value) || typeof value.op !== 'string' || !this.readsComponent(value, bound)) {
      return value
    }
    if (value.op === 'faq') {
      return isArrayFaq(value) ? this.rewriteIndexedFaq(value, bound) : this.rewrite(value, bound)
    }
    if (value.op === 'index') return this.rewrite(value, bound)
    if (value.op === 'apply_operator') this.fail('a definition reference survived expansion')
    // Read at the cell, the operand would read the enclosing lift loop; read
    // over every column, the op's shape, perm or axis would need renumbering.
    if (wholeArrayOps.has(value.op))
      this.fail(`'${value.op}' consumes a whole array of the component`)
    if (value.op === 'makearray') {
      return { ...value, values: array(value.values).map((v) => this.arrayOperand(v, bound)) }
    }
    if (Array.isArray(value.args)) {
      return { ...value, args: value.args.map((arg) => this.arrayOperand(arg, bound)) }
    }
    return value
  }

  /** `readArray` as a value: a variable becomes a `faq` over its own index sets at the cell. */
  private arrayValue(value: unknown, bound: ReadonlySet<string>): unknown {
    const read = this.readArray(value, bound)
    if (!(read instanceof ColumnVariable)) return read
    const shape = this.table.shapes.get(this.componentVariable(read.name, bound)!) ?? []
    const loops = freshLoops(
      new Set([...bound, ...this.lift, ...this.own, read.name]),
      shape.length,
    )
    return query(loops, rangesFor(loops, shape), this.readAt(read.name, bound, loops))
  }

  /** An operand of an array read at the cell: an array one read as an array, a scalar one at the cell. */
  private arrayOperand(value: unknown, bound: ReadonlySet<string>): unknown {
    if (isConstArray(value)) return value
    return this.arrayRank(value, bound) === undefined
      ? this.rewrite(value, bound)
      : this.arrayValue(value, bound)
  }

  rewriteFaq(faq: JsonObject, bound: ReadonlySet<string> = new Set()): JsonObject {
    const inner = new Set([...bound, ...boundLoopSymbols(faq)])
    const out = this.rewriteFields(faq, faqBodyFields, inner)
    // A computed input denotes the same whole array as its index base in expr.
    // Named inputs stay names; their new host indices are in expr.
    if (Array.isArray(faq.args)) {
      out.args = faq.args.map((input) =>
        isArrayFaq(input) ? this.rewriteIndexedFaq(input, inner) : input,
      )
    }
    return out
  }

  private rewriteIndexedFaq(faq: JsonObject, bound: ReadonlySet<string>): JsonObject {
    const out = this.rewriteFaq(faq, bound)
    const inputs = array(out.args).slice()
    const collect = (value: Expr): void => {
      if (!isObject(value) || typeof value.op !== 'string' || value.op === 'faq') return
      if (value.op === 'index') {
        const [name, ...subscripts] = array(value.args)
        if (
          typeof name === 'string' &&
          this.readsLifted(name, subscripts) &&
          !inputs.includes(name)
        ) {
          inputs.push(name)
        }
      }
      forEachChild(value as ExpressionNode, collect)
    }
    for (const key of faqBodyFields) collect(out[key] as Expr)
    if (inputs.length > 0) out.args = inputs
    return out
  }

  /** Whether `subscripts` read `name` at the cell of the lift axes. */
  private readsLifted(name: string, subscripts: unknown[]): boolean {
    if (this.table.placement === undefined) {
      return this.lift.every((symbol, i) => symbol === subscripts[i])
    }
    return (
      this.lift.length > 0 &&
      this.table.placement.stored.has(name) &&
      this.lift.every((symbol) => subscripts.includes(symbol))
    )
  }

  private rewriteFields(
    expression: JsonObject,
    fields: string[],
    bound: ReadonlySet<string>,
  ): JsonObject {
    const out = { ...expression }
    for (const key of fields) {
      if (Object.hasOwn(expression, key)) out[key] = this.rewrite(expression[key], bound)
    }
    return out
  }

  private gatherFaq(
    faq: JsonObject,
    substitutions: Map<string, unknown>,
    bound: ReadonlySet<string>,
  ): unknown {
    const ranges = { ...record(faq.ranges) }
    for (const symbol of substitutions.keys()) delete ranges[symbol]
    for (const [symbol, range] of Object.entries(ranges)) {
      ranges[symbol] = remapRangeParents(range, substitutions, this.table.indexSets, this.fail)
    }
    const stripped: JsonObject = { ...faq, ranges, output_idx: [] }
    for (const key of faqBodyFields) {
      if (Object.hasOwn(faq, key)) stripped[key] = substituteLoops(faq[key] as Expr, substitutions)
    }
    if (Array.isArray(faq.args)) {
      stripped.args = faq.args.map((input) => substituteLoops(input as Expr, substitutions))
    }
    return Object.keys(ranges).length === 0 && !Object.hasOwn(stripped, 'filter')
      ? this.rewrite(stripped.expr, bound)
      : this.rewriteFaq(stripped, bound)
  }

  private nestedFaq(faq: JsonObject, bound: ReadonlySet<string>): unknown {
    const outputs = strings(faq.output_idx)
    if (outputs.length === 0) return this.rewriteFaq(faq, bound)
    // A literal output index is a dimension too: positions count it.
    const slots = array(faq.output_idx)
    const substitutions = new Map<string, unknown>()
    for (const [i, symbol] of slots.entries()) {
      if (typeof symbol !== 'string') continue
      const axis = rangeAxis(faq, symbol)
      const loop =
        axis === undefined
          ? slots.length === this.own.length
            ? this.own[i]
            : undefined
          : this.at.get(axis)
      if (loop === undefined) this.fail(`array-valued faq output '${symbol}' has no result loop`)
      substitutions.set(
        symbol,
        axis === undefined ? this.inlineCoordinate(faq, symbol, this.position(loop), 1) : loop,
      )
    }
    return this.gatherFaq(faq, substitutions, bound)
  }

  private position(loop: string): unknown {
    const bounds = array(record(this.outputFaq?.ranges)[loop])
    const start = integer(bounds[0])
    if (start === undefined) return loop
    const step = bounds.length === 3 ? integer(bounds[1]) : 1
    return step !== undefined && step !== 1
      ? addOffset(node('/', addOffset(loop, -start), step), 1)
      : addOffset(loop, 1 - start)
  }

  private inlineCoordinate(
    faq: JsonObject,
    symbol: string,
    coordinate: unknown,
    origin: number,
  ): unknown {
    const range = record(faq.ranges)[symbol]
    if (range === undefined || rangeAxis(faq, symbol) !== undefined) {
      return addOffset(coordinate, 1 - origin)
    }
    const bounds = array(range)
    const start = integer(bounds[0])
    const step = bounds.length === 3 ? integer(bounds[1]) : 1
    if (start === undefined || step === undefined || ![2, 3].includes(bounds.length)) {
      this.fail(`unreadable range for faq output '${symbol}'`)
    }
    return step === 1
      ? addOffset(coordinate, start - origin)
      : addOffset(node('*', addOffset(coordinate, -origin), step), start)
  }

  private nestedMakearray(makearray: JsonObject, bound: ReadonlySet<string>): unknown {
    const values = array(makearray.values)
    const coordinates = this.own.map((loop) => this.position(loop))
    let result: unknown = 0
    for (const [i, region] of array(makearray.regions).entries()) {
      const dims = array(region)
      if (dims.length !== this.own.length) {
        this.fail(
          `nested makearray region rank ${dims.length} differs from result rank ${this.own.length}`,
        )
      }
      const starts: number[] = []
      const conditions: JsonObject[] = []
      let empty = false
      for (const [d, dim] of dims.entries()) {
        const [start, end] = array(dim)
        const lower = integer(start)
        const upper = integer(end)
        if (lower === undefined || upper === undefined) {
          this.fail('nested makearray region bounds must fold to integers')
        }
        starts.push(lower)
        empty ||= upper < lower
        conditions.push(node('>=', coordinates[d], lower), node('<=', coordinates[d], upper))
      }
      // esm-spec §4.3.2: an empty region contributes nothing.
      if (empty) continue
      const value = values[i]
      const outputs = isObject(value) && value.op === 'faq' ? strings(value.output_idx) : []
      let cell: unknown
      if (isObject(value) && outputs.length > 0) {
        const used = new Set<string>([...bound, ...this.own])
        collectNames(value, used)
        const fresh = freshLoops(used, dims.length)
        const covering = coverRegion(value, dims, fresh, (message) => this.fail(message))
        cell = this.gatherRegionFaq(
          covering,
          strings(covering.output_idx),
          coordinates,
          starts,
          bound,
        )
      } else cell = this.rewrite(value, bound)
      if (conditions.length === 0) result = cell
      else {
        const inside = conditions.reduce((left, right) => node('and', left, right))
        result = node('ifelse', inside, cell, result)
      }
    }
    return result
  }

  private gatherRegionFaq(
    faq: JsonObject,
    outputs: string[],
    coordinates: unknown[],
    starts: number[],
    bound: ReadonlySet<string>,
  ): unknown {
    const substitutions = new Map<string, unknown>()
    for (const [d, symbol] of outputs.entries()) {
      substitutions.set(symbol, this.inlineCoordinate(faq, symbol, coordinates[d], starts[d]))
    }
    return this.gatherFaq(faq, substitutions, bound)
  }
}

function liftMakearray(
  makearray: JsonObject,
  ownShape: string[],
  lift: string[],
  liftRanges: JsonObject,
  liftSizes: unknown[],
  cell: (loops: string[], axes: string[], outputFaq?: JsonObject) => Cell,
  used: ReadonlySet<string>,
  aliases: string[],
  place: (lifted: unknown[], own: unknown[]) => unknown[],
  fail: Fail,
): JsonObject {
  if (liftSizes.some((size) => size === undefined)) {
    fail('a makearray right-hand side needs the sizes of all lift axes')
  }
  const extraBounds = liftSizes.map((size) => [1, size])
  const regions = array(makearray.regions).map(array)
  const fresh = freshLoops(used, ownShape.length)
  const values = array(makearray.values).map((value, i) => {
    const region = regions[i]
    if (
      region?.some((dim) => {
        const [lower, upper] = array(dim).map(integer)
        return lower !== undefined && upper !== undefined && upper < lower
      })
    )
      return 0
    if (numericValue(value) !== undefined) return value
    if (isObject(value) && value.op === 'faq' && strings(value.output_idx).length > 0) {
      const covering = coverRegion(value, region, fresh, fail)
      const regionFaq = freshenFaqOutputs(covering, aliases)
      const own = strings(regionFaq.output_idx)
      return {
        ...cell(own, ownShape, regionFaq).rewriteFaq(regionFaq),
        output_idx: place(lift, own),
        ranges: { ...liftRanges, ...record(regionFaq.ranges) },
      }
    }
    if (
      !region?.every((dim) => {
        const [lower, upper] = array(dim).map(integer)
        return lower !== undefined && lower === upper
      })
    ) {
      fail('a scalar makearray region value requires a single cell on each component axis')
    }
    const ranges = { ...liftRanges }
    for (const [d, symbol] of fresh.entries()) setOwn(ranges, symbol, region[d])
    return query(place(lift, fresh) as string[], ranges, cell([], []).rewrite(value))
  })
  return {
    ...makearray,
    regions: regions.map((region) => {
      if (region.length !== ownShape.length)
        fail('makearray region rank differs from its result rank')
      return place(extraBounds, region)
    }),
    values,
  }
}

export function liftEquation(
  { equation, path }: EquationSite,
  table: ComponentShapes,
  axes: string[],
  liftSizes: unknown[],
  location: string,
): void {
  const fail: Fail = (message) => {
    throw new EsmMachineryError(
      ERROR_CODES.LIFT_OVER_UNSUPPORTED,
      `${location}: lift_over equation for ${JSON.stringify(equation.lhs)}: ${message}`,
    )
  }
  const target = lhsTarget(equation.lhs, equation.rhs)
  if (target === undefined)
    fail('expected a variable, an identity indexed definition, D(x), or ic(x)')
  const key = table.resolve(path, target.name)
  if (key === undefined) fail(`'${target.name}' is not a component variable`)
  const ownShape = table.shapes.get(key) ?? []
  const place = (lifted: unknown[], own: unknown[]): unknown[] =>
    table.place(key, lifted, own, fail)
  const used = new Set<string>()
  collectNames(equation, used)
  const fresh = freshLoops(used, axes.length + ownShape.length)
  const lift = fresh.slice(0, axes.length)
  let own = fresh.slice(axes.length)
  // Reserve the equation loops before choosing any singleton region loops.
  for (const symbol of fresh) used.add(symbol)
  const liftRanges = rangesFor(lift, axes)
  const cell = (loops: string[], loopAxes: string[], outputFaq?: JsonObject): Cell =>
    new Cell(table, path, lift, loops, loopAxes, fail, outputFaq)
  const rhs = equation.rhs
  const outputs = isObject(rhs) && rhs.op === 'faq' ? strings(rhs.output_idx) : []
  let lhsRanges = { ...liftRanges, ...rangesFor(own, ownShape) }
  if (isObject(rhs) && outputs.length > 0) {
    if (outputs.length !== ownShape.length)
      fail('right-hand-side faq output rank differs from its result rank')
    const faq = freshenFaqOutputs(rhs, own)
    own = strings(faq.output_idx)
    const outputAxes = own.map((symbol, d) => rangeAxis(faq, symbol) ?? ownShape[d])
    lhsRanges = { ...liftRanges, ...record(faq.ranges) }
    equation.rhs = {
      ...cell(own, outputAxes, faq).rewriteFaq(faq),
      output_idx: place(lift, own),
      ranges: lhsRanges,
    }
  } else if (isObject(rhs) && rhs.op === 'makearray') {
    equation.rhs = liftMakearray(
      rhs,
      ownShape,
      lift,
      liftRanges,
      liftSizes,
      cell,
      used,
      own,
      place,
      fail,
    )
  } else {
    if (new Set(ownShape).size !== ownShape.length) fail('the result shape repeats an index set')
    equation.rhs = query(place(lift, own) as string[], lhsRanges, cell(own, ownShape).rewrite(rhs))
  }
  if (target.kind === 'indexed') equation.lhs = target.name
  if (target.kind === 'D') {
    const outputs = place(lift, own) as string[]
    const derivative = { ...node('D', node('index', target.name, ...outputs)), wrt: 't' }
    // A derivative LHS needs the output loops, while reduction loops on the
    // RHS belong only to its own body.
    const ranges = Object.fromEntries(outputs.map((symbol) => [symbol, lhsRanges[symbol]]))
    equation.lhs = query(outputs, ranges, derivative)
  }
}

/** `value` with a copy for every cell of `axes`, the first axis outermost. */
export function replicateDefault(
  value: unknown,
  axes: string[],
  sizes: unknown[],
  location: string,
  key: string,
): unknown {
  let out = value
  for (let i = axes.length - 1; i >= 0; i--) {
    const size = integer(sizes[i])
    if (size === undefined || size < 0) {
      throw new EsmMachineryError(
        ERROR_CODES.LIFT_OVER_UNSUPPORTED,
        `${location}: cannot replicate array default of '${key}' over '${axes[i]}' without a folded integer size`,
      )
    }
    const inner = out
    out = Array.from({ length: size }, () => deepClone(inner))
  }
  return out
}

function liftSystem(
  system: JsonObject,
  path: string[],
  table: ComponentShapes,
  axes: string[],
  liftSizes: unknown[],
  location: string,
): void {
  delete system.tests
  delete system.examples
  for (const field of ['discrete_events', 'continuous_events', 'events', 'reactions']) {
    if (system[field] == null || (field === 'reactions' && array(system[field]).length === 0)) {
      continue
    }
    throw new EsmMachineryError(
      ERROR_CODES.LIFT_OVER_UNSUPPORTED,
      `${location}: lift_over does not support '${field}' on system '${path.join('.')}'`,
    )
  }
  for (const declarations of [system.variables, system.species]) {
    for (const [name, declaration] of Object.entries(record(declarations))) {
      if (!isObject(declaration)) continue
      const key = variableKey(path, name)
      declaration.shape = [...axes, ...(table.shapes.get(key) ?? [])]
      if (!Array.isArray(declaration.default)) continue
      declaration.default = replicateDefault(declaration.default, axes, liftSizes, location, key)
    }
  }
  const placeholder = record(system.placeholder)
  if (Array.isArray(placeholder.shape)) placeholder.shape = [...axes, ...strings(placeholder.shape)]
  for (const [name, child] of Object.entries(record(system.subsystems))) {
    if (isObject(child)) liftSystem(child, [...path, name], table, axes, liftSizes, location)
  }
}

/** Apply the last mount-edge rewrite, after resolving and renaming the leaf. */
export function applyMountLiftOver(
  component: unknown,
  edge: { lift_over?: unknown },
  leafIndexSets: unknown,
  hostIndexSets: unknown,
  hostEnv: Readonly<Record<string, number>>,
  location: string,
  liftedSiblings: ReadonlySet<string> = new Set(),
  selfName?: string,
): void {
  const axes = readAxes(edge, location)
  if (axes === undefined || !isObject(component)) return
  const leaf = record(leafIndexSets)
  const host = record(hostIndexSets)
  for (const axis of axes) {
    if (Object.hasOwn(leaf, axis)) {
      throw new EsmMachineryError(
        ERROR_CODES.LIFT_OVER_INVALID,
        `${location}: lift_over axis '${axis}' is already used by the mounted component after index_set_rename`,
      )
    }
    if (!Object.hasOwn(host, axis)) {
      throw new EsmMachineryError(
        ERROR_CODES.UNDEFINED_INDEX_SET,
        `${location}: lift_over axis '${axis}' is not declared by the mounting document`,
      )
    }
  }
  const liftSizes = axes.map((axis) => record(foldMountContribution(host[axis], hostEnv)).size)
  const section = component.species === undefined ? 'models' : 'reaction_systems'
  const wrapper = { [section]: { mounted: component } }
  const expanded = expandDocument(wrapper)[section].mounted
  const table = new ComponentShapes(expanded, leaf)
  refuseLiftedReads(expanded, liftedSiblings, location, selfName)
  liftSystem(expanded, [], table, axes, liftSizes, location)
  for (const equation of table.equations) liftEquation(equation, table, axes, liftSizes, location)

  // Keep resolver sidecars on the extracted component while replacing its JSON.
  for (const key of Object.keys(component)) delete component[key]
  for (const [key, value] of Object.entries(expanded)) setOwn(component, key, value)
}
