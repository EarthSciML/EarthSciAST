/**
 * Whether what defines an arrayed unknown covers its declared shape (esm-spec
 * §6.3 `shape`, §4.3.1, §11.4.3), and whether an `output_idx` names each of its
 * symbols once (§4.3.1).
 *
 * `region-cover.ts` reads the left-hand sides of the equations writing an
 * unknown and counts a whole-variable one (`u`, `D(u)`) as covering everything.
 * This module reads the right-hand side of such an equation: an array it builds
 * has extents of its own, and they must be the declared ones. Called at flatten
 * and by `validate`. It also puts an initial condition's aggregations on the
 * axes their index sets name ({@link placeInFrame}). Mirrors Rust's
 * `shape_cover`.
 */

import { carryTemplateOrigin } from './template-origin.js'
import { forEachChild, isExprNode } from './expression.js'
import type { Expr } from './expression.js'
import { isFloatLit, numericValue } from './numeric-literal.js'
import { isElementwiseNode } from './op-registry.js'
import type { Expression, ExpressionNode } from './types.js'

/**
 * What a right-hand side gives values to: every element of the unknown (a
 * definition, or `D(u)`), or the elements an initial condition sets, which may
 * be some of them (esm-spec §11.4.3).
 */
export type CoverTarget = 'whole' | 'initial'

/**
 * The inclusive positions an array covers on one axis; `repeats` for a
 * singleton output index, `undefined` for a range without a known extent.
 */
type Span = readonly [number, number] | 'repeats' | undefined

/** An array whose extents are not the declared ones. */
export interface ShapeMismatch {
  readonly declared: readonly number[]
  readonly covered: ReadonlyArray<readonly [number, number]>
}

/** The fields of a `faq` this module reads. */
type Faq = ExpressionNode & {
  output_idx?: unknown[]
  ranges?: Record<string, unknown>
}

/** The refusal's text for the unknown shown as `name` over `shape`. */
export function mismatchMessage(
  found: ShapeMismatch,
  name: string,
  shape: readonly string[],
  target: CoverTarget,
): string {
  const covered = found.covered.map(([lo, hi]) => `${lo}:${hi}`).join(', ')
  const [what, rule] =
    target === 'whole'
      ? [
          'the right-hand side defining it',
          'a right-hand side covers its declared shape exactly (esm-spec §6.3)',
        ]
      : [
          'its initial condition',
          'an initial condition sets elements of its declared shape only (esm-spec §11.4.3)',
        ]
  return (
    `'${name}' declares shape [${shape.join(', ')}] with extents ` +
    `[${found.declared.join(', ')}], but ${what} covers [${covered}]; ${rule}`
  )
}

/** The refusal's `details` payload. */
export function mismatchDetails(
  found: ShapeMismatch,
  name: string,
  shape: readonly string[],
): Record<string, unknown> {
  return {
    variable: name,
    result_shape: [...shape],
    declared_extents: [...found.declared],
    covered: found.covered.map((span) => [...span]),
  }
}

const allDistinct = (names: readonly string[]): boolean => new Set(names).size === names.length

function outputsOf(node: Faq): unknown[] {
  return Array.isArray(node.output_idx) ? node.output_idx : []
}

const isSingleton = (sym: unknown): boolean => typeof sym !== 'string' && numericValue(sym) === 1

/** The index set a range names with `{from}`, when it has no `of`. */
function rangeSet(range: unknown): string | undefined {
  if (typeof range !== 'object' || range === null || Array.isArray(range)) return undefined
  const { from } = range as { from?: unknown }
  return typeof from === 'string' ? from : undefined
}

/**
 * The index sets the output indices range over, or `undefined` when one ranges
 * over something else (an inline interval, a singleton).
 */
function namedSets(node: Faq): string[] | undefined {
  const sets: string[] = []
  for (const sym of outputsOf(node)) {
    const from = typeof sym === 'string' ? rangeSet(node.ranges?.[sym]) : undefined
    if (from === undefined) return undefined
    sets.push(from)
  }
  return sets
}

/**
 * The positions output index `sym` covers. A stepped range has one element per
 * value, numbered `1..n` (esm-spec §4.3.1); with `cells`, the whole right-hand
 * side of an initial condition, it sets the cells its values name.
 */
function spanOf(
  sym: unknown,
  node: Faq,
  extents: ReadonlyMap<string, number>,
  cells: boolean,
): Span {
  if (isSingleton(sym)) return 'repeats'
  const range = typeof sym === 'string' ? node.ranges?.[sym] : undefined
  if (Array.isArray(range)) {
    const values = inlineValues(range)
    if (values === undefined) return undefined
    const { start, step, count } = values
    if (step === 1) return [start, start + count - 1]
    const last = start + (count - 1) * step
    return cells && count > 0 ? [Math.min(start, last), Math.max(start, last)] : [1, count]
  }
  const from = rangeSet(range)
  const extent = from === undefined ? undefined : extents.get(from)
  return extent === undefined || (range as { of?: unknown }).of !== undefined
    ? undefined
    : [1, extent]
}

/** The `count` values from `start` by `step` an inline range takes. */
interface Values {
  start: number
  step: number
  count: number
}

/** The values of an inline range, `undefined` for any other range. */
function inlineValues(range: unknown): Values | undefined {
  if (!Array.isArray(range)) return undefined
  const ends = range.map((e) => (isFloatLit(e) ? undefined : numericValue(e)))
  if (!ends.every((v): v is number => v !== undefined && Number.isInteger(v))) return undefined
  if (ends.length !== 2 && ends.length !== 3) return undefined
  const [start, step, stop] =
    ends.length === 2 ? [ends[0]!, 1, ends[1]!] : (ends as [number, number, number])
  if (step === 0) return undefined
  return { start, step, count: Math.max(0, Math.floor((stop - start) / step) + 1) }
}

/** Whether two ranges take a value in common. */
function valuesMeet(a: Values, b: Values): boolean {
  const [few, many] = a.count <= b.count ? [a, b] : [b, a]
  for (let k = 0; k < few.count; k++) {
    const position = (few.start + k * few.step - many.start) / many.step
    if (Number.isInteger(position) && position >= 0 && position < many.count) return true
  }
  return false
}

type InitialAxes = Array<Values | undefined>

/** Index individual cells by coordinate. Keep wider ranges compact, including
 * non-inline axes which cover every value (esm-spec §11.4.3). */
export class InitialCoverage {
  private readonly cells = new Map<string, InitialAxes>()
  private readonly regions: InitialAxes[] = []
  private rank?: number

  /** Record a nonempty condition and report whether it overlaps an earlier one. */
  add(expr: Expression): boolean {
    const e = expr as Expr
    const axes =
      isExprNode(e) && e.op === 'faq'
        ? outputsOf(e as Faq).map((sym) =>
            typeof sym === 'string' ? inlineValues((e as Faq).ranges?.[sym]) : undefined,
          )
        : []
    if (axes.some((v) => v?.count === 0)) return false
    const meets = (before: InitialAxes) =>
      axes.every((v, d) => {
        const other = before[d]
        return !v || !other || valuesMeet(v, other)
      })
    if (this.regions.some(meets)) return true
    // Missing trailing axes cover every value, so only compare keys at equal rank.
    if (axes.every((v) => v?.count === 1)) {
      this.rank ??= axes.length
      if (axes.length === this.rank) {
        const key = axes.map((v) => v!.start).join(',')
        if (this.cells.has(key)) return true
        this.cells.set(key, axes)
        return false
      }
    }
    for (const cell of this.cells.values()) {
      if (meets(cell)) return true
    }
    this.regions.push(axes)
    return false
  }
}

/** The extents of a literal array's nested lists, `undefined` when ragged. */
function literalExtents(value: unknown): number[] | undefined {
  if (!Array.isArray(value)) return []
  const inner = value.map(literalExtents)
  const [first = []] = inner
  const same = (e: number[] | undefined): boolean =>
    e !== undefined && e.length === first.length && e.every((n, d) => n === first[d])
  return inner.every(same) ? [value.length, ...first] : undefined
}

/** The extents `makearray` regions assemble, `undefined` when not known yet. */
function regionExtents(regions: unknown): number[] | undefined {
  const extents: number[] = []
  for (const region of regions as unknown[][][]) {
    const pairs = region.map((pair) => pair.map((b) => numericValue(b as Expr)))
    if (!pairs.flat().every((b) => b !== undefined && Number.isInteger(b))) return undefined
    if (extents.length === 0) extents.push(...pairs.map(() => 0))
    if (pairs.length !== extents.length) return undefined
    if (pairs.some(([lo, hi]) => hi! < lo!)) continue
    pairs.forEach(([, hi], d) => {
      extents[d] = Math.max(extents[d]!, hi!)
    })
  }
  return extents
}

/**
 * The extents of an array written out in place, a `makearray` (esm-spec §4.3.2)
 * or a literal array: it covers `1 … n` on each axis. `undefined` for any other
 * node, a scalar literal, and extents that are not known yet.
 */
function assembledExtents(node: ExpressionNode): number[] | undefined {
  const { op, regions, value } = node as { op: string; regions?: unknown; value?: unknown }
  let extents: number[] | undefined
  if (op === 'makearray' && Array.isArray(regions)) extents = regionExtents(regions)
  if (op === 'const') extents = literalExtents(value)
  return extents === undefined || extents.length === 0 ? undefined : extents
}

/** The spans of an aggregation placed by position, or `undefined` for one that is not. */
function aggregationSpans(
  node: Faq,
  shape: readonly string[],
  extents: ReadonlyMap<string, number>,
  cells: boolean,
): Span[] | undefined {
  const outputs = outputsOf(node)
  // A value-invention node's extent is the count of the values it finds.
  const invents = node.distinct === true || (isExprNode(node.expr) && node.expr.op === 'distinct')
  if (outputs.length === 0 || invents || firstRepeated(outputs) !== undefined) return undefined
  const sets = namedSets(node)
  if (
    sets !== undefined &&
    allDistinct(sets) &&
    (allDistinct(shape) || sets.every((s) => shape.includes(s)))
  ) {
    return undefined // placed by name, where an index set the shape lacks is refused
  }
  return outputs.map((sym) => spanOf(sym, node, extents, cells))
}

/**
 * The first array on the value path of `rhs` whose extents are not those of the
 * declared `shape`; `undefined` when there is none or an extent is unknown.
 * `extents` gives each index set's.
 *
 * The value path is `rhs` itself and the operands of its elementwise operators.
 * An aggregation over distinct index sets is placed by name (esm-spec §4.3.4
 * rule 1), so it covers the shape in any order and repeats along the axes it
 * leaves out; one the shape lacks is refused where it is placed. Any other
 * array, a `makearray` and a literal one included, is placed by position. As the
 * whole right-hand side it has the declared extents, or for an initial condition
 * lies within them, a singleton output index repeating along its axis; as an
 * operand it may also have one element on an axis or leave out trailing axes
 * (§4.3.4 rule 2).
 */
export function shapeMismatch(
  rhs: Expression,
  shape: readonly string[],
  target: CoverTarget,
  extents: ReadonlyMap<string, number>,
): ShapeMismatch | undefined {
  if (shape.length === 0) return undefined
  const declared = shape.map((axis) => extents.get(axis))
  const differs = (span: Span, want: number | undefined, operand: boolean): boolean => {
    if (span === undefined || span === 'repeats' || want === undefined) return false
    const [lo, hi] = span
    const extent = Math.max(hi - lo + 1, 0)
    if (operand) return extent !== want && extent !== 1
    return target === 'whole' ? extent !== want : extent > 0 && (lo < 1 || hi > want)
  }
  const find = (e: Expr, operand: boolean): ShapeMismatch | undefined => {
    if (!isExprNode(e)) return undefined
    const assembled = assembledExtents(e as ExpressionNode)
    if (e.op === 'faq' || assembled !== undefined) {
      const spans =
        assembled?.map((n): Span => [1, n]) ??
        aggregationSpans(e as Faq, shape, extents, target !== 'whole' && !operand)
      if (spans === undefined) return undefined
      const fits = spans.length === shape.length || (operand && spans.length < shape.length)
      if (fits && !spans.some((span, d) => differs(span, declared[d], operand))) return undefined
      const known = declared.filter((n): n is number => n !== undefined)
      const covered = spans.flatMap((span): Array<readonly [number, number]> =>
        span === undefined ? [] : [span === 'repeats' ? [1, 1] : span],
      )
      return known.length === declared.length && covered.length === spans.length
        ? { declared: known, covered }
        : undefined
    }
    if (!isElementwiseNode(e)) return undefined
    for (const arg of e.args ?? []) {
      const found = find(arg as Expr, true)
      if (found !== undefined) return found
    }
    return undefined
  }
  return find(rhs as Expr, false)
}

/** The first symbol `outputs` names twice (`1` is a singleton axis, not a symbol). */
export function firstRepeated(outputs: readonly unknown[]): string | undefined {
  const seen = new Set<string>()
  for (const sym of outputs) {
    if (typeof sym !== 'string') continue
    if (seen.has(sym)) return sym
    seen.add(sym)
  }
  return undefined
}

/** Every `output_idx` in `expr` that names a symbol twice, with that symbol. */
export function repeatedOutputIndices(
  expr: Expression,
): Array<{ outputs: unknown[]; symbol: string }> {
  const found: Array<{ outputs: unknown[]; symbol: string }> = []
  const visit = (e: Expr): void => {
    if (!isExprNode(e)) return
    if (e.op === 'faq') {
      const outputs = outputsOf(e as Faq)
      const symbol = firstRepeated(outputs)
      if (symbol !== undefined) found.push({ outputs, symbol })
    }
    forEachChild(e, visit)
  }
  visit(expr as Expr)
  return found
}

/** The refusal's text for the symbol `symbol` of `outputs`. */
export function repeatedMessage(outputs: readonly unknown[], symbol: string): string {
  const shown = outputs.map((sym) => (typeof sym === 'string' ? sym : numericValue(sym)))
  return (
    `output_idx [${shown.join(', ')}] names the symbol '${symbol}' more than once; a symbol ` +
    `names one loop, so each output axis needs its own (esm-spec §4.3.1)`
  )
}

/** An aggregation ranges over an index set the target does not have. */
export class ForeignSetError extends Error {
  constructor(
    readonly sets: readonly string[],
    readonly foreign: string,
  ) {
    super(foreign)
  }
}

/**
 * `expr` with each aggregation on its value path put in the frame of a target
 * over `axes`.
 *
 * - One that ranges over named index sets gets one output index per target axis,
 *   in the target's order: its own where it ranges over that index set, a fresh
 *   one otherwise, along which it repeats (esm-spec §4.3.4 rule 1). One that
 *   names an index set twice keeps its own frame.
 * - One with as many output indices as the target has axes gets a fresh index
 *   over the target's axis for each singleton `1`, along which it repeats
 *   (§4.3.1).
 *
 * @throws {@link ForeignSetError}
 */
export function placeInFrame(expr: Expression, axes: readonly string[]): Expression {
  if (!isExprNode(expr)) return expr
  if (expr.op === 'faq') return aggregationInFrame(expr as Faq, axes)
  if (!isElementwiseNode(expr) || expr.args === undefined) return expr
  const args = expr.args.map((arg) => placeInFrame(arg, axes))
  if (args.every((arg, i) => arg === expr.args![i])) return expr
  return carryTemplateOrigin(expr, { ...expr, args } as Expression & object)
}

/**
 * `value`, the whole right-hand side of an initial condition, as an aggregation
 * over the cells it covers when it is an array written out in place that is
 * shorter than `axes`: it sets those cells (esm-spec §11.4.3), as an aggregation
 * over inline intervals does.
 */
export function cellsSet(
  value: Expression,
  axes: readonly string[],
  extents: ReadonlyMap<string, number>,
): Expression {
  const covered = isExprNode(value) ? assembledExtents(value as ExpressionNode) : undefined
  if (covered === undefined || covered.length !== axes.length) return value
  if (covered.every((n, d) => n >= (extents.get(axes[d]!) ?? n))) return value
  const syms = axes.map((axis, d) => `_${d + 1}_${axis}`)
  return {
    op: 'faq',
    args: [],
    output_idx: syms,
    ranges: Object.fromEntries(syms.map((sym, d) => [sym, [1, covered[d]]])),
    expr: { op: 'index', args: [value, ...syms] },
  } as unknown as Expression
}

function aggregationInFrame(node: Faq, axes: readonly string[]): Expression {
  const outputs = outputsOf(node)
  let own: unknown[]
  if (outputs.length === axes.length && outputs.some(isSingleton)) {
    own = outputs.map((sym) => (isSingleton(sym) ? undefined : sym))
  } else {
    const sets = namedSets(node)
    if (sets === undefined || sets.length === 0 || !allDistinct(sets) || !allDistinct(axes)) {
      return node as Expression
    }
    if (sets.length === axes.length && sets.every((s, d) => s === axes[d])) {
      return node as Expression
    }
    const foreign = sets.find((s) => !axes.includes(s))
    if (foreign !== undefined) throw new ForeignSetError(sets, foreign)
    own = axes.map((axis) => (sets.includes(axis) ? outputs[sets.indexOf(axis)] : undefined))
  }
  const used = new Set<string>()
  const collect = (e: Expr): void => {
    if (typeof e === 'string') used.add(e)
    if (!isExprNode(e)) return
    for (const sym of outputsOf(e as Faq)) used.add(String(sym))
    for (const sym of Object.keys((e as Faq).ranges ?? {})) used.add(sym)
    forEachChild(e, collect)
  }
  collect(node as Expr)
  const ranges: Record<string, unknown> = { ...node.ranges }
  const outputIdx = axes.map((axis, d) => {
    if (own[d] !== undefined) return own[d]
    let sym = `_${axis}`
    while (used.has(sym)) sym = `_${sym}`
    used.add(sym)
    ranges[sym] = { from: axis }
    return sym
  })
  return carryTemplateOrigin(node, { ...node, output_idx: outputIdx, ranges } as Expression &
    object)
}
