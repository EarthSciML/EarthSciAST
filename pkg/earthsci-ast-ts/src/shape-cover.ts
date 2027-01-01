/**
 * Whether what defines an arrayed unknown covers its declared shape (esm-spec
 * §6.3 `shape`, §4.3.1, §11.4.3), and whether an `output_idx` names each of its
 * symbols once (§4.3.1).
 *
 * `region-cover.ts` reads the left-hand sides of the equations writing an
 * unknown. This module reads the right-hand sides: an array one builds has extents
 * of its own, and they must fit the cells the left-hand side writes (§4.3.4).
 * Called at flatten and by `validate`. It also puts an initial condition's aggregations on the
 * axes their index sets name ({@link placeInFrame}). Mirrors Rust's
 * `shape_cover`.
 */

import { updateRules } from './classification.js'
import { carryTemplateOrigin } from './template-origin.js'
import { forEachChild, isExprNode } from './expression.js'
import type { Expr } from './expression.js'
import { isFloatLit, numericValue } from './numeric-literal.js'
import { isElementwiseNode } from './op-registry.js'
import { integerLiteral, shiftedIndex, stripD } from './region-cover.js'
import type { Expression, ExpressionNode, ModelVariable } from './types.js'

/**
 * What a right-hand side gives values to: every element of the unknown (a
 * definition, or `D(u)`), the `cells` an indexed left-hand side ranges over, or the
 * elements an initial condition sets, which may be some of them (esm-spec §11.4.3).
 */
export type CoverTarget = 'whole' | 'cells' | 'initial'

/**
 * What a right-hand side aligns with (esm-spec §4.3.4): the axes of the cells of the
 * unknown `name` it gives values to, each with its index set and its extent,
 * `undefined` where it has none or it is not known.
 */
export interface ValueFrame {
  readonly name: string
  readonly target: CoverTarget
  readonly sets: ReadonlyArray<string | undefined>
  readonly extents: ReadonlyArray<number | undefined>
}

type Shape = readonly string[]
type Extents = ReadonlyMap<string, number>

/** The frame of the whole of the unknown `name` over `shape`. */
export function declaredFrame(
  name: string,
  shape: Shape,
  target: CoverTarget,
  extents: Extents,
): ValueFrame {
  return { name, target, sets: shape, extents: shape.map((set) => extents.get(set)) }
}

/** The index sets of `frame` when every axis has one. */
export function namedAxes(frame: ValueFrame): string[] | undefined {
  const sets = frame.sets.filter((s): s is string => s !== undefined)
  return sets.length === frame.sets.length ? sets : undefined
}

/**
 * The frame of the right-hand side of a definition or a derivative, from its
 * left-hand side (esm-spec §4.3.4, §6.3.1); `undefined` for a left-hand side with no
 * axes to align with, or of a form not read here. `shapeOf` gives each unknown's
 * declared shape.
 *
 * Under `w` or `D(w)` it is the whole of `w`. Under `faq{k…}(w[…])` it is one axis per
 * output index, over the index set its range names, else the one `w` declares where
 * the index is a subscript. A bare `w[k…]` takes its ranges from the right-hand
 * `faq`, so only its index sets are known.
 */
export function equationFrame(
  lhs: Expression,
  rhs: Expression,
  shapeOf: (name: string) => Shape | undefined,
  extents: Extents,
): ValueFrame | undefined {
  const node = stripD(lhs)
  if (typeof node === 'string') {
    const shape = shapeOf(node) ?? []
    return shape.length === 0 ? undefined : declaredFrame(node, shape, 'whole', extents)
  }
  if (!isExprNode(node)) return undefined
  const faq = node.op === 'faq' ? node : undefined
  if (faq !== undefined) {
    if (faq.expr === undefined || faq.filter != null || faq.join != null || faq.key != null) {
      return undefined
    }
  }
  const target = faq === undefined ? node : stripD(faq.expr as Expression)
  const loops = faq ?? rhs
  if (!isExprNode(target) || target.op !== 'index') return undefined
  if (!isExprNode(loops) || loops.op !== 'faq') return undefined
  const [name, ...subscripts] = target.args ?? []
  if (typeof name !== 'string') return undefined
  const shape = shapeOf(name) ?? []
  const declared = new Map<string, string | undefined>()
  for (const [d, sub] of subscripts.entries()) {
    if (integerLiteral(sub) !== undefined) continue
    const symbol = shiftedIndex(sub)?.[0]
    if (symbol === undefined || declared.has(symbol)) return undefined
    declared.set(symbol, shape.length === subscripts.length ? shape[d] : undefined)
  }
  const outputs = outputsOf(loops as Faq)
  if (outputs.length === 0 || outputs.length !== declared.size) return undefined
  if (!outputs.every((s): s is string => typeof s === 'string' && declared.has(s))) return undefined
  return {
    name,
    target: 'cells',
    sets: outputs.map(
      (s) => rangeSetName((faq as Faq | undefined)?.ranges?.[s]) ?? declared.get(s),
    ),
    extents: outputs.map((s) => {
      const span = faq === undefined ? undefined : spanOf(s, faq as Faq, extents, false)
      return Array.isArray(span) ? Math.max(span[1] - span[0] + 1, 0) : undefined
    }),
  }
}

/**
 * The inclusive positions an array covers on one axis; `repeats` for a
 * singleton output index, `undefined` for a range without a known extent.
 */
type Span = readonly [number, number] | 'repeats' | undefined

/** An array whose extents do not fit its frame. */
export interface ShapeMismatch {
  readonly frame: ValueFrame
  readonly covered: ReadonlyArray<readonly [number, number]>
}

/** The fields of a `faq` this module reads. */
type Faq = ExpressionNode & {
  output_idx?: unknown[]
  ranges?: Record<string, unknown>
}

/** The refusal's text for the unknown shown as `name`. */
export function mismatchMessage({ frame, covered }: ShapeMismatch, name: string): string {
  const over = `[${frame.sets.join(', ')}] with extents [${frame.extents.join(', ')}]`
  const defining = `but the right-hand side defining it covers`
  const spans = `[${covered.map(([lo, hi]) => `${lo}:${hi}`).join(', ')}]`
  switch (frame.target) {
    case 'whole':
      return (
        `'${name}' declares shape ${over}, ${defining} ${spans}; a right-hand side has the ` +
        'declared extent or one element on each axis (esm-spec §6.3, §4.3.4)'
      )
    case 'cells':
      return (
        `'${name}' is written over ${over}, ${defining} ${spans}; a right-hand side has the ` +
        'extent written or one element on each axis (esm-spec §4.3.4)'
      )
    case 'initial':
      return (
        `'${name}' declares shape ${over}, but its initial condition covers ${spans}; an ` +
        'initial condition sets elements of its declared shape only (esm-spec §11.4.3)'
      )
  }
}

/** The refusal's `details` payload. */
export function mismatchDetails({ frame, covered }: ShapeMismatch): Record<string, unknown> {
  return {
    variable: frame.name,
    result_shape: [...frame.sets],
    declared_extents: [...frame.extents],
    covered: covered.map((span) => [...span]),
  }
}

const allDistinct = (names: readonly unknown[]): boolean => new Set(names).size === names.length

function outputsOf(node: Faq): unknown[] {
  return Array.isArray(node.output_idx) ? node.output_idx : []
}

const isSingleton = (sym: unknown): boolean => typeof sym !== 'string' && numericValue(sym) === 1

/** The index set a range names with `{from}`. */
function rangeSet(range: unknown): string | undefined {
  if (typeof range !== 'object' || range === null || Array.isArray(range)) return undefined
  const { from } = range as { from?: unknown }
  return typeof from === 'string' ? from : undefined
}

/** The index set a `{"from": X}` range names, when it has no `of`. */
export function rangeSetName(range: unknown): string | undefined {
  const name = rangeSet(range)
  return name !== undefined && (range as { of?: unknown }).of === undefined ? name : undefined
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

/** Only parameters with a scalar declaration and no incoming data have a
 * known scalar shape here. An unshaped observed name can hold an array. */
export function scalarParameter(
  v: Pick<ModelVariable, 'shape' | 'default' | 'update'> | undefined,
): boolean {
  return (
    v !== undefined &&
    (!Array.isArray(v.shape) || v.shape.length === 0) &&
    !Array.isArray(v.default) &&
    !updateRules(v.update).some((rule) => rule.kind === 'data' && rule.from != null)
  )
}

/** Positional operands of concat and transpose (§4.3.4–5). Keep unknown
 * extents distinct from scalars ([]), and read shared subexpressions once. */
function rearrangedExtents(
  root: ExpressionNode,
  scalar: (name: string) => boolean,
): number[] | undefined {
  const seen = new Map<ExpressionNode, number[] | undefined>()
  function read(e: Expression): number[] | undefined {
    if (typeof e === 'string') return scalar(e) ? [] : undefined
    if (!isExprNode(e)) return []
    if (!seen.has(e)) seen.set(e, dimensions(e))
    return seen.get(e)
  }
  function dimensions(node: ExpressionNode): number[] | undefined {
    if (node.op === 'const') return literalExtents(node.value)
    if (node.op !== 'concat' && node.op !== 'transpose' && !isElementwiseNode(node)) {
      return assembledExtents(node)
    }
    const parts: number[][] = []
    for (const arg of node.args ?? []) {
      const shape = read(arg)
      if (!shape) return undefined
      parts.push(shape)
    }
    const first = parts[0]
    if (!first) return undefined
    if (node.op === 'transpose') {
      if (parts.length !== 1) return undefined
      if (!node.perm) return [...first].reverse()
      const perm = node.perm
      if (
        perm.length !== first.length ||
        new Set(perm).size !== first.length ||
        perm.some((d) => first[d] === undefined)
      )
        return undefined
      return perm.map((d) => first[d]!)
    }
    if (node.op === 'concat') {
      const axis = node.axis ?? 0
      const joined = first.length ? [...first] : [1]
      if (joined[axis] === undefined) return undefined
      joined[axis] = 0
      for (const shape of parts) {
        const part = shape.length ? shape : [1]
        if (part.length !== joined.length || part.some((n, d) => d !== axis && n !== joined[d]))
          return undefined
        joined[axis] = joined[axis]! + part[axis]!
      }
      return joined
    }
    // Anonymous axes align from the left, with trailing singleton axes.
    const out: number[] = []
    for (const part of parts) {
      for (const [d, n] of part.entries()) {
        const current = out[d] ?? 1
        if (current !== 1 && n !== 1 && current !== n) return undefined
        out[d] = current === 1 ? n : current
      }
    }
    return out
  }
  return read(root)
}

/** The spans of an aggregation placed by position, or `undefined` for one that is not. */
function aggregationSpans(
  node: Faq,
  shape: ReadonlyArray<string | undefined>,
  extents: ReadonlyMap<string, number>,
  cells: boolean,
): Span[] | undefined {
  const outputs = outputsOf(node)
  // A value-invention node's extent is the count of the values it finds.
  const invents = node.distinct === true || (isExprNode(node.expr) && node.expr.op === 'distinct')
  if (outputs.length === 0 || invents || firstRepeated(outputs) !== undefined) return undefined
  const sets = namedSets(node)
  if (sets?.length === shape.length && sets.every((s, d) => s === shape[d])) return undefined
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
 * The first array on the value path of `rhs` whose extents do not fit `frame`;
 * `undefined` when there is none or an extent is unknown. `extents` gives each index
 * set's.
 *
 * The value path is `rhs` itself and the operands of its elementwise operators.
 * An aggregation over distinct index sets is placed by name (esm-spec §4.3.4
 * rule 1), so it covers the frame in any order and repeats along the axes it
 * leaves out; one the frame lacks is refused where it is placed. Any other array, a
 * `makearray` and a literal one included, is placed by position: it has the frame's
 * extent or one element on each axis and may leave out trailing axes (§4.3.4
 * rule 2). As the whole of an initial condition it lies within the declared extents
 * instead, a singleton output index repeating along its axis.
 */
export function shapeMismatch(
  rhs: Expression,
  frame: ValueFrame,
  extents: Extents,
  scalar: (name: string) => boolean,
): ShapeMismatch | undefined {
  const rank = frame.sets.length
  if (rank === 0) return undefined
  const differs = (span: Span, want: number | undefined, byPosition: boolean): boolean => {
    if (span === undefined || span === 'repeats' || want === undefined) return false
    const [lo, hi] = span
    const extent = Math.max(hi - lo + 1, 0)
    if (byPosition) return extent !== want && extent !== 1
    return extent > 0 && (lo < 1 || hi > want)
  }
  for (const e of valuePathArrays(rhs)) {
    const byPosition = e !== rhs || frame.target !== 'initial'
    const assembled =
      e.op === 'concat' || e.op === 'transpose' ? rearrangedExtents(e, scalar) : assembledExtents(e)
    const spans =
      assembled?.map((n): Span => [1, n]) ??
      (e.op === 'faq' ? aggregationSpans(e as Faq, frame.sets, extents, !byPosition) : undefined)
    if (spans === undefined) continue
    const fits = spans.length === rank || (byPosition && spans.length < rank)
    if (fits && !spans.some((span, d) => differs(span, frame.extents[d], byPosition))) continue
    const covered = spans.flatMap((span): Array<readonly [number, number]> =>
      span === undefined ? [] : [span === 'repeats' ? [1, 1] : span],
    )
    if (!frame.extents.includes(undefined) && covered.length === spans.length) {
      return { frame, covered }
    }
  }
  return undefined
}

/**
 * The operator nodes that end the value path of `expr`: `expr` itself, or what the
 * operands of its elementwise operators lead to, each shared node once.
 */
function valuePathArrays(expr: Expression): Set<ExpressionNode> {
  const seen = new Set<ExpressionNode>()
  const ends = new Set<ExpressionNode>()
  const visit = (e: Expression): void => {
    if (!isExprNode(e) || seen.has(e)) return
    seen.add(e)
    if (isElementwiseNode(e)) (e.args ?? []).forEach(visit)
    else ends.add(e)
  }
  visit(expr)
  return ends
}

/**
 * Refuse an aggregation on the value path of `expr` over an index set that a target
 * over `axes` lacks (esm-spec §4.3.4 rule 1).
 *
 * @throws {@link ForeignSetError}
 */
export function checkSetsInFrame(expr: Expression, axes: readonly string[]): void {
  for (const e of valuePathArrays(expr)) if (e.op === 'faq') setsToPlace(e as Faq, axes)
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

/** Each faq body aligns with its output axes alone, excluding contracted loops. */
export function checkBodyFrames(
  expr: Expression,
  extents: Extents,
  check: (body: Expression, frame: ValueFrame) => void,
): void {
  const visit = (e: Expr): void => {
    if (!isExprNode(e)) return
    if (e.op === 'faq') {
      const node = e as Faq
      const outputs = outputsOf(node)
      const sets = outputs.map((s) =>
        typeof s === 'string' ? rangeSet(node.ranges?.[s]) : undefined,
      )
      const sizes = outputs.map((s) => {
        const span = spanOf(s, node, extents, false)
        return span === 'repeats' ? 1 : span && span[1] - span[0] + 1
      })
      for (const body of [node.expr, node.filter]) {
        if (body == null) continue
        const array = [...valuePathArrays(body)].some((a) =>
          a.op === 'faq'
            ? outputsOf(a as Faq).length > 0
            : assembledExtents(a) !== undefined ||
              ['reshape', 'transpose', 'concat'].includes(a.op),
        )
        if (array) check(body, { name: 'faq', target: 'cells', sets, extents: sizes })
      }
    }
    forEachChild(e, visit)
  }
  visit(expr as Expr)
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

/**
 * The index sets by which `node` is placed over `axes`, or `undefined` when it keeps
 * its own frame.
 *
 * @throws {@link ForeignSetError}
 */
function setsToPlace(node: Faq, axes: readonly string[]): string[] | undefined {
  const sets = namedSets(node)
  if (sets === undefined || sets.length === 0) return undefined
  if (sets.length === axes.length && sets.every((s, d) => s === axes[d])) return undefined
  if (!allDistinct(sets) || !allDistinct(axes)) return undefined
  const foreign = sets.find((s) => !axes.includes(s))
  if (foreign !== undefined) throw new ForeignSetError(sets, foreign)
  return sets
}

function aggregationInFrame(node: Faq, axes: readonly string[]): Expression {
  const outputs = outputsOf(node)
  let own: unknown[]
  if (outputs.length === axes.length && outputs.some(isSingleton)) {
    own = outputs.map((sym) => (isSingleton(sym) ? undefined : sym))
  } else {
    const sets = setsToPlace(node, axes)
    if (sets === undefined) return node as Expression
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
