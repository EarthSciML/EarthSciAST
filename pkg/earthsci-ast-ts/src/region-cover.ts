/**
 * The region cover of an arrayed unknown (esm-spec §4.9.4, "Where the balance
 * is checked" item 2, Q-149).
 *
 * An arrayed unknown counts as one unknown and the equations that write it as
 * one equation, provided their left-hand sides cover its index space exactly
 * once. This module reads the region each left-hand side writes and checks the
 * cover; the flatten-time balance ({@link checkFlattenedBalance} in
 * `flatten.ts`) turns a finding into `equation_count_mismatch`.
 *
 * A region is a BOX: one integer range per axis, with a step. Every check here
 * works on the ranges' ends and steps, never on elements, so its cost does not
 * grow with the extent of the array.
 */

import { deepEqualExpr, isExprNode } from './expression.js'
import { isFloatLit, numericValue } from './numeric-literal.js'
import { deepEqual } from './operator-definitions.js'
import { substitute } from './substitute.js'
import type { Expression, ExpressionNode } from './types.js'
import { lhsAssignmentTarget } from './validate/expr-utils.js'

/**
 * The indices `lo, lo + step, …, hi` along one axis, as `[lo, hi, step]`: `hi` is
 * one of them, `step` is positive, and it is 1 when there is a single index.
 * Empty when `hi < lo`.
 */
export type Interval = readonly [number, number, number]

/** One interval per axis. */
export type Box = readonly Interval[]

/**
 * The part of a variable one left-hand side writes: all of it, a box of it, or
 * a form the cover check does not analyse (`unanalysable`).
 */
export type Region =
  | { readonly kind: 'whole' }
  | { readonly kind: 'box'; readonly box: Box }
  | { readonly kind: 'unanalysable' }

/** What one left-hand side writes: the variable and the region of it. */
export interface LhsWrite {
  readonly target: string
  readonly region: Region
}

const UNANALYSABLE: Region = { kind: 'unanalysable' }

/** The `faq` fields that make a left-hand side write less than a box. */
const FAQ_RESTRICTING_KEYS: readonly string[] = ['filter', 'join', 'key', 'reduce']

/** An integer literal's value, or `undefined` (a float literal `2.0` is not one). */
export function integerLiteral(e: unknown): number | undefined {
  if (isFloatLit(e)) return undefined
  const v = numericValue(e)
  return v !== undefined && Number.isInteger(v) ? v : undefined
}

/** `e` without one enclosing `D`. */
export function stripD(e: Expression): Expression {
  return isExprNode(e) && e.op === 'D' && e.args?.[0] !== undefined ? e.args[0] : e
}

/**
 * The variable a left-hand side writes and the region of it, or `undefined`
 * when it writes no variable (an implicit `f(x) ~ 0`).
 *
 * - `u` or `D(u)`: the whole variable.
 * - `index(u, k₁, …)` (or its `D`) with every subscript an integer literal: one
 *   element.
 * - a `faq` whose `expr` is `index(u, …)` (or its `D`), each subscript an output
 *   index `s`, `s + c` (or `c + s`) or `s - c` (`c` an integer literal), every
 *   output index used exactly once, each ranging over `[start, stop]`,
 *   `[start, step, stop]` or `{"from": <interval index set>}` without `of`: a box
 *   (empty when a range's start is past its stop).
 *
 * Any other `index` or `faq` form (a `filter`, `join`, `key` or `reduce` on the
 * `faq` among them) still names its target, with an unanalysable region.
 */
export function lhsWrite(
  lhs: Expression,
  indexSets: Readonly<Record<string, unknown>>,
): LhsWrite | undefined {
  const inner = stripD(lhs)
  if (typeof inner === 'string') return { target: inner, region: { kind: 'whole' } }
  if (isExprNode(inner) && inner.op === 'index') {
    const write = indexWrite(inner, pointInterval)
    if (write !== undefined) return write
  }
  if (isExprNode(inner) && inner.op === 'faq' && inner.expr !== undefined) {
    const body = stripD(inner.expr as Expression)
    if (isExprNode(body) && body.op === 'index' && typeof body.args?.[0] === 'string') {
      return { target: body.args[0], region: faqRegion(inner, body, indexSets) }
    }
  }
  const target = lhsAssignmentTarget(lhs)
  return target === undefined ? undefined : { target, region: UNANALYSABLE }
}

/** An `index(u, …)` target, its subscripts read by `axis` into a box. */
function indexWrite(
  node: ExpressionNode,
  axis: (subscript: Expression) => Interval | undefined,
): LhsWrite | undefined {
  const [head, ...subscripts] = node.args ?? []
  if (typeof head !== 'string') return undefined
  const box: Interval[] = []
  for (const sub of subscripts) {
    const interval = axis(sub)
    if (interval === undefined) return { target: head, region: UNANALYSABLE }
    box.push(interval)
  }
  return {
    target: head,
    region: box.length > 0 ? { kind: 'box', box } : UNANALYSABLE,
  }
}

function pointInterval(sub: Expression): Interval | undefined {
  const k = integerLiteral(sub)
  return k === undefined ? undefined : [k, k, 1]
}

/** A subscript `s`, `s + c`, `c + s` or `s - c`, as `[s, c]` (`[s, -c]` for `s - c`). */
export function shiftedIndex(sub: Expression): [string, number] | undefined {
  if (typeof sub === 'string') return [sub, 0]
  if (!isExprNode(sub) || (sub.op !== '+' && sub.op !== '-')) return undefined
  const args = sub.args ?? []
  if (args.length !== 2) return undefined
  const [a, b] = args
  if (typeof a === 'string') {
    const c = integerLiteral(b)
    if (c !== undefined) return [a, sub.op === '+' ? c : -c]
  }
  const c = integerLiteral(a)
  if (sub.op === '+' && typeof b === 'string' && c !== undefined) return [b, c]
  return undefined
}

/** The indices of `[start, step, stop]`, or `undefined` for a zero step. */
function steppedInterval(start: number, step: number, stop: number): Interval | undefined {
  if (step === 0) return undefined
  const count = Math.floor((stop - start) / step) + 1
  if (count <= 1) return [start, count === 1 ? start : start - 1, 1]
  const last = start + (count - 1) * step
  return [Math.min(start, last), Math.max(start, last), Math.abs(step)]
}

/** The interval an output index ranges over, when it is one of the analysable forms. */
function rangeInterval(
  range: unknown,
  indexSets: Readonly<Record<string, unknown>>,
): Interval | undefined {
  if (Array.isArray(range)) {
    const ends = range.map(integerLiteral)
    if (ends.some((v) => v === undefined)) return undefined
    if (ends.length === 2) return steppedInterval(ends[0]!, 1, ends[1]!)
    if (ends.length === 3) return steppedInterval(ends[0]!, ends[1]!, ends[2]!)
    return undefined
  }
  if (typeof range !== 'object' || range === null) return undefined
  const { from, ...rest } = range as { from?: unknown }
  if (typeof from !== 'string' || Object.keys(rest).length > 0) return undefined
  const size = intervalSize(indexSets[from])
  return size === undefined ? undefined : [1, size, 1]
}

/** The size of an `interval` index set, when it is a known integer. */
export function intervalSize(set: unknown): number | undefined {
  if (typeof set !== 'object' || set === null) return undefined
  const { kind, size } = set as { kind?: unknown; size?: unknown }
  if (kind !== 'interval') return undefined
  const n = integerLiteral(size)
  return n !== undefined && n >= 0 ? n : undefined
}

function faqRegion(
  faq: ExpressionNode,
  target: ExpressionNode,
  indexSets: Readonly<Record<string, unknown>>,
): Region {
  const fields = faq as unknown as Record<string, unknown>
  if (FAQ_RESTRICTING_KEYS.some((k) => fields[k] != null) || (faq.args ?? []).length > 0) {
    return UNANALYSABLE
  }
  const outputs = (faq as { output_idx?: unknown }).output_idx
  const ranges = (faq as { ranges?: unknown }).ranges as Record<string, unknown> | undefined
  if (!Array.isArray(outputs) || typeof ranges !== 'object' || ranges === null) return UNANALYSABLE
  const used = new Set<string>()
  const box: Interval[] = []
  for (const sub of (target.args ?? []).slice(1)) {
    const shifted = shiftedIndex(sub)
    if (shifted === undefined) return UNANALYSABLE
    const [s, c] = shifted
    if (!outputs.includes(s) || used.has(s)) return UNANALYSABLE
    used.add(s)
    const interval = rangeInterval(ranges[s], indexSets)
    if (interval === undefined) return UNANALYSABLE
    box.push([interval[0] + c, interval[1] + c, interval[2]])
  }
  // Every output index must be a subscript, or the `faq` writes one element
  // once per value of the missing index.
  if (box.length === 0 || used.size !== new Set(outputs).size || used.size !== outputs.length) {
    return UNANALYSABLE
  }
  return { kind: 'box', box }
}

// ---------------------------------------------------------------------------
// Two left-hand sides over the same cells
// ---------------------------------------------------------------------------

type IndexSets = Readonly<Record<string, unknown>>

/**
 * `lhs` with its loops written on it, or `undefined` when it has none to write.
 * The subscripts of a bare-index definition `index(u, k…) ~ faq{k…}(…)` are bound
 * by its right-hand side (esm-spec §6.3.1), so its left-hand side alone is
 * `faq{k…}(index(u, k…))`. Any other form is already complete, unless a subscript
 * reads a loop symbol, a name with no dot, that nothing binds this way.
 */
export function withOwnLoops(lhs: Expression, rhs: Expression): Expression | undefined {
  if (!isExprNode(lhs) || lhs.op !== 'index') return lhs
  const [operand, ...subscripts] = lhs.args ?? []
  if (!subscripts.some(readsLoopSymbol)) return lhs
  if (!isExprNode(rhs) || rhs.op !== 'faq' || typeof operand !== 'string') return undefined
  const { output_idx, ranges } = rhs
  if (output_idx?.length !== subscripts.length || ranges === undefined) return undefined
  const own: [string, unknown][] = []
  for (const [axis, s] of subscripts.entries()) {
    if (typeof s !== 'string' || output_idx[axis] !== s || !(s in ranges)) return undefined
    own.push([s, (ranges as Record<string, unknown>)[s]])
  }
  return {
    op: 'faq',
    args: [],
    output_idx: [...output_idx],
    ranges: Object.fromEntries(own),
    expr: lhs,
  } as Expression
}

/** Whether `subscript` reads a name with no dot. In a flattened equation a declared name has one. */
function readsLoopSymbol(subscript: Expression): boolean {
  if (typeof subscript === 'string') return !subscript.includes('.')
  return isExprNode(subscript) && (subscript.args ?? []).some(readsLoopSymbol)
}

/**
 * Whether the left-hand sides `a` and `b` write the same elements of one
 * variable in the same loops, so their right-hand sides add element by element
 * (esm-libraries-spec §4.7.1 step 3).
 *
 * Both name the same variable, whose declared `shape` is given when it has one.
 * Equal left-hand sides do, and two whole-variable ones. A whole-variable and a
 * per-cell one do when the per-cell one runs over the whole variable, one loop
 * per axis in axis order. Two per-cell ones do when, pairing their output indices
 * in order, the ranges visit the same indices in the same order and the
 * subscripts are equal. A form this cannot decide does not.
 */
export function sameCells(
  a: Expression,
  b: Expression,
  shape: readonly string[] | undefined,
  indexSets: IndexSets,
): boolean {
  const wholeA = writesWholeVariable(a)
  const wholeB = writesWholeVariable(b)
  if ((wholeA && wholeB) || deepEqualExpr(a, b)) return true
  const declared = shape !== undefined && shape.length > 0 ? shape : undefined
  if (wholeA || wholeB) {
    const cells = lhsCells(wholeA ? b : a)
    return cells !== undefined && coversWholeVariable(cells, declared, indexSets)
  }
  const x = lhsCells(a)
  const y = lhsCells(b)
  if (
    x === undefined ||
    y === undefined ||
    x.loops.length !== y.loops.length ||
    x.subscripts.length !== y.subscripts.length
  ) {
    return false
  }
  const paired = Object.fromEntries(y.loops.map((s, i) => [s, x.loops[i]]))
  return (
    x.subscripts.every((sub, k) => {
      const theirs = substitute(y.subscripts[k], paired) as Expression
      if (deepEqualExpr(sub, theirs)) return true
      const [ours, other] = [shiftedIndex(sub), shiftedIndex(theirs)]
      return ours !== undefined && ours[0] === other?.[0] && ours[1] === other[1]
    }) &&
    x.loops.every((s, i) =>
      sameRange(x.ranges[i], renamedRange(y.ranges[i], paired), axisSet(x, s, declared), indexSets),
    )
  )
}

/** `x` or `D(x)`, not an element or a per-cell form. */
export function writesWholeVariable(lhs: Expression): boolean {
  return typeof stripD(lhs) === 'string'
}

/**
 * A per-cell left-hand side: the output indices of its `faq` with their ranges
 * (none for `index(u, …)`), and the subscripts of the variable.
 */
interface LhsCells {
  readonly loops: readonly string[]
  readonly ranges: readonly unknown[]
  readonly subscripts: readonly Expression[]
}

/**
 * `lhs` read as a per-cell write, or `undefined` when it is not one or its `faq`
 * does more than range over its output indices.
 */
function lhsCells(lhs: Expression): LhsCells | undefined {
  let node = stripD(lhs)
  let loops: string[] = []
  let ranges: unknown[] = []
  if (isExprNode(node) && node.op === 'faq') {
    const { filter, join, key, output_idx, ranges: declared, expr } = node
    if (filter != null || join != null || key != null || expr === undefined) return undefined
    if (!Array.isArray(output_idx) || typeof declared !== 'object') return undefined
    if (!output_idx.every((s): s is string => typeof s === 'string')) return undefined
    const names = Object.keys(declared)
    loops = output_idx
    if (new Set(loops).size !== loops.length || names.length !== loops.length) return undefined
    if (!loops.every((s) => names.includes(s))) return undefined
    ranges = loops.map((s) => (declared as Record<string, unknown>)[s])
    node = stripD(expr as Expression)
  }
  if (!isExprNode(node) || node.op !== 'index' || typeof node.args?.[0] !== 'string') {
    return undefined
  }
  const subscripts = node.args.slice(1)
  return subscripts.length > 0 ? { loops, ranges, subscripts } : undefined
}

function coversWholeVariable(
  cells: LhsCells,
  shape: readonly string[] | undefined,
  indexSets: IndexSets,
): boolean {
  const { loops, ranges, subscripts } = cells
  if (subscripts.length !== loops.length) return false
  if (shape !== undefined && shape.length !== loops.length) return false
  return loops.every((s, axis) => {
    const at = shiftedIndex(subscripts[axis])
    if (at === undefined || at[0] !== s || at[1] !== 0) return false
    const range = ranges[axis]
    if (shape !== undefined) return sameRange({ from: shape[axis] }, range, shape[axis], indexSets)
    if (indexSetName(range) !== undefined) return true
    // No declared extent: a range that starts at 1 may be all of it.
    const visited = visitedIndices(range, undefined, indexSets)
    return visited !== undefined && visited.start === 1 && visited.step === 1
  })
}

/** The index set `shape` names on the axis the loop `s` subscripts. */
function axisSet(
  cells: LhsCells,
  s: string,
  shape: readonly string[] | undefined,
): string | undefined {
  if (shape?.length !== cells.subscripts.length) return undefined
  return shape[cells.subscripts.findIndex((sub) => shiftedIndex(sub)?.[0] === s)]
}

/** `range` with the parents its `of` names renamed. */
function renamedRange(range: unknown, names: Readonly<Record<string, string>>): unknown {
  const of = (range as { of?: unknown } | null)?.of
  if (!Array.isArray(of)) return range
  return { ...(range as object), of: of.map((s) => names[s as string] ?? s) }
}

/** The index set of a `{"from": <set>}` range without `of`. */
function indexSetName(range: unknown): string | undefined {
  if (typeof range !== 'object' || range === null || Array.isArray(range)) return undefined
  const { from, ...rest } = range as { from?: unknown }
  return typeof from === 'string' && Object.keys(rest).length === 0 ? from : undefined
}

/**
 * Two ranges visit the same indices in the same order. Two that both name an
 * index set name the same one: a `faq` aligns by the names of its sets (esm-spec
 * §4.3.4), not by their sizes.
 */
function sameRange(
  a: unknown,
  b: unknown,
  axis: string | undefined,
  indexSets: IndexSets,
): boolean {
  if (!Array.isArray(a) && !Array.isArray(b)) return deepEqual(a, b)
  const x = visitedIndices(a, axis, indexSets)
  const y = visitedIndices(b, axis, indexSets)
  return x !== undefined && x.start === y?.start && x.step === y.step && x.count === y.count
}

/**
 * The indices a range visits, in order. A `{"from": <set>}` range is read only
 * when `set` is the axis's own, or the axis has none.
 */
function visitedIndices(
  range: unknown,
  axis: string | undefined,
  indexSets: IndexSets,
): { start: number; step: number; count: number } | undefined {
  const name = indexSetName(range)
  if (name !== undefined && axis !== undefined && name !== axis) return undefined
  const interval = rangeInterval(range, indexSets)
  if (interval === undefined) return undefined
  const [lo, hi, step] = interval
  const count = Math.max(Math.floor((hi - lo) / step) + 1, 0)
  const falling = Array.isArray(range) && range.length === 3 && (integerLiteral(range[1]) ?? 0) < 0
  return falling && count > 1 ? { start: hi, step: -step, count } : { start: lo, step, count }
}

// ---------------------------------------------------------------------------
// The cover check
// ---------------------------------------------------------------------------

/** One equation's region of the unknown, with the equation's position. */
export interface WrittenRegion {
  readonly equation: number
  readonly region: Region
}

/** Why a cover fails, and the element that shows it. */
export interface CoverFinding {
  readonly kind: 'gap' | 'overlap' | 'outside'
  /** The element left uncovered, written twice, or written outside the space. */
  readonly element: number[]
  /** For an overlap, the two equations; otherwise the one equation (outside) or none (gap). */
  readonly equations: number[]
  /** The index space checked, one interval per axis. */
  readonly space: Interval[]
}

/**
 * Check that `regions` cover the index space exactly once.
 *
 * `declaredRank` is the number of axes the unknown's `shape` names (0 for
 * none), and `declaredExtents` their sizes when every one is known (an
 * `interval` with a `size`). With no extents the space is the smallest box
 * holding every element written: on each axis, from the smallest index written
 * to the largest, so nothing written can fall outside it. A box
 * that writes nothing (a range whose start is past its stop) is ignored.
 * Returns `undefined` when the cover holds or cannot be checked (an
 * unanalysable region, or boxes whose rank differs from each other's or from
 * the declared rank).
 */
export function checkCover(
  regions: readonly WrittenRegion[],
  declaredRank: number,
  declaredExtents: readonly number[] | undefined,
): CoverFinding | undefined {
  if (regions.some((r) => r.region.kind === 'unanalysable')) return undefined
  const boxes: { equation: number; box: Box }[] = []
  const wholes: number[] = []
  for (const r of regions) {
    if (r.region.kind === 'whole') wholes.push(r.equation)
    else if (r.region.kind === 'box' && r.region.box.every(([lo, hi]) => lo <= hi)) {
      boxes.push({ equation: r.equation, box: r.region.box })
    }
  }
  const ranks = new Set(boxes.map((b) => b.box.length))
  if (declaredRank > 0) ranks.add(declaredRank)
  if (ranks.size > 1) return undefined
  const rank = [...ranks][0] ?? 1

  const space: Interval[] =
    declaredExtents !== undefined
      ? declaredExtents.map((n) => [1, n, 1] as Interval)
      : Array.from({ length: rank }, (_, d): Interval =>
          boxes.length === 0
            ? [1, 1, 1]
            : [
                boxes.reduce((m, b) => Math.min(m, b.box[d]![0]), Infinity),
                boxes.reduce((m, b) => Math.max(m, b.box[d]![1]), -Infinity),
                1,
              ],
        )
  for (const { equation, box } of boxes) {
    const outside = box.some(([lo, hi], d) => lo < space[d]![0] || hi > space[d]![1])
    if (!outside) continue
    const element = box.map(([lo, hi], d) => (lo < space[d]![0] ? lo : hi > space[d]![1] ? hi : lo))
    return { kind: 'outside', element, equations: [equation], space }
  }

  // A whole-variable equation is one region covering all of the space.
  if (wholes.length > 1 || (wholes.length === 1 && boxes.length > 0)) {
    const other = boxes[0]
    const element = other !== undefined ? other.box.map(([lo]) => lo) : space.map(([lo]) => lo)
    return {
      kind: 'overlap',
      element,
      equations: [wholes[0]!, other !== undefined ? other.equation : wholes[1]!],
      space,
    }
  }
  if (wholes.length === 1 || stripsCover(boxes, space)) return undefined

  const overlap = firstOverlap(boxes)
  if (overlap !== undefined) return { ...overlap, space }

  // Disjoint boxes inside the space cover it exactly when their volumes sum to
  // its volume.
  const covered = boxes.reduce((v, b) => v + volume(b.box), 0)
  if (covered >= volume(space)) return undefined
  const element = firstUncovered(
    boxes.map((b) => b.box),
    space,
  )
  return { kind: 'gap', element, equations: [], space }
}

/** How many indices the axis holds, up to `upto` when given. */
function count([lo, hi, step]: Interval, upto = hi): number {
  const last = Math.min(hi, upto)
  return last < lo ? 0 : Math.floor((last - lo) / step) + 1
}

/** The elements a box holds. */
function volume(box: readonly Interval[]): number {
  return box.reduce((v, axis) => v * count(axis), 1)
}

/**
 * The boxes' extents meet; when neither has a step, so do the boxes.
 */
function extentsMeet(a: Box, b: Box): boolean {
  return a.every(([lo, hi], d) => lo <= b[d]![1] && b[d]![0] <= hi)
}

/** Every axis of the box has step 1. */
function isDense(box: Box): boolean {
  return box.every(([, , step]) => step === 1)
}

/** `a mod m`, in `0 … m - 1`. */
function modulo(a: bigint, m: bigint): bigint {
  return ((a % m) + m) % m
}

/** `[gcd(a, m), x]` with `a * x ≡ gcd(a, m) (mod m)`, for positive `a`, `m`. */
function gcdAndInverse(a: bigint, m: bigint): [bigint, bigint] {
  let [r0, r1, x0, x1] = [a, m, 1n, 0n]
  while (r1 !== 0n) {
    const q = r0 / r1
    ;[r0, r1, x0, x1] = [r1, r0 - q * r1, x1, x0 - q * x1]
  }
  return [r0, x0]
}

/**
 * The smallest index two axes share. `a`'s indices are `lo + step * k`; those
 * `b`'s step also reaches recur every least common multiple of the two steps.
 */
function commonIndex(a: Interval, b: Interval): number | undefined {
  const first = Math.max(a[0], b[0])
  const last = Math.min(a[1], b[1])
  if (first > last) return undefined
  if (a[2] === 1 && b[2] === 1) return first
  // A product of two steps can pass 2^53.
  const [lo, step, otherLo, otherStep] = [a[0], a[2], b[0], b[2]].map(BigInt) as [
    bigint,
    bigint,
    bigint,
    bigint,
  ]
  const [divisor, inverse] = gcdAndInverse(step, otherStep)
  if ((otherLo - lo) % divisor !== 0n) return undefined
  const lcm = (step / divisor) * otherStep
  const shared = lo + step * (((otherLo - lo) / divisor) * inverse)
  const index = BigInt(first) + modulo(shared - BigInt(first), lcm)
  return index <= BigInt(last) ? Number(index) : undefined
}

/** The element two boxes share with the smallest index on every axis. */
function commonElement(a: Box, b: Box): number[] | undefined {
  const element: number[] = []
  for (const [d, axis] of a.entries()) {
    const index = commonIndex(axis, b[d]!)
    if (index === undefined) return undefined
    element.push(index)
  }
  return element
}

/**
 * Certify an exact strip partition by chaining ranges along its only varying
 * axis, one chain per residue class of their common step.
 */
function stripsCover(boxes: readonly { box: Box }[], space: Box): boolean {
  if (boxes.length < 2 || boxes[0]!.box.length !== space.length) return false
  const spans = (box: Box, d: number): boolean =>
    box[d]![0] === space[d]![0] && box[d]![1] === space[d]![1] && box[d]![2] === 1
  const axis = space.findIndex((_, d) => !spans(boxes[0]!.box, d))
  if (axis < 0) return false
  let stride: number | undefined
  const ends = new Map<number, number>()
  for (const { box } of boxes) {
    if (space.some((_, d) => d !== axis && !spans(box, d))) return false
    const [lo, hi, step] = box[axis]!
    if (!Number.isSafeInteger(lo) || !Number.isSafeInteger(hi) || ends.has(lo)) return false
    // A single index has no spacing and joins any chain.
    if (lo !== hi && (stride ??= step) !== step) return false
    ends.set(lo, hi)
  }
  stride ??= 1
  // A missing start fails at once, so a large step still costs O(boxes).
  const [start, stop] = space[axis]!
  for (let first = start; first <= stop && first - start < stride; first++) {
    for (let next = first; next <= stop;) {
      const end = ends.get(next)
      if (end === undefined) return false
      ends.delete(next)
      next = end + stride
    }
  }
  return ends.size === 0
}

interface BoxIndex {
  readonly bounds: Box
  readonly inner: Box
  readonly earliest: number
  /** No box in the node has a step. */
  readonly dense: boolean
  readonly children?: readonly [BoxIndex, BoxIndex]
}

/**
 * A balanced k-d tree over lower and upper endpoints. Overlap is an orthogonal
 * query in 2d endpoint dimensions. Only nodes cut by its boundary need descent,
 * so queries visit O(n^(1 - 1/(2d))) nodes for fixed box rank d. Two stepped
 * boxes can interleave, so a node holding one is searched to its leaves.
 */
function boxIndex(boxes: readonly { box: Box }[], order: number[], depth = 0): BoxIndex {
  if (order.length === 1) {
    const rank = order[0]!
    const bounds = boxes[rank]!.box
    return { bounds, inner: bounds, earliest: rank, dense: isDense(bounds) }
  }
  const rank = boxes[order[0]!]!.box.length
  const axis = depth % rank
  const end = Math.floor(depth / rank) % 2
  order.sort((a, b) => boxes[a]!.box[axis]![end]! - boxes[b]!.box[axis]![end]!)
  const mid = Math.floor(order.length / 2)
  const left = boxIndex(boxes, order.slice(0, mid), depth + 1)
  const right = boxIndex(boxes, order.slice(mid), depth + 1)
  return {
    bounds: left.bounds.map(([lo, hi], d) => [
      Math.min(lo, right.bounds[d]![0]),
      Math.max(hi, right.bounds[d]![1]),
      1,
    ]),
    inner: left.inner.map(([lo, hi], d) => [
      Math.max(lo, right.inner[d]![0]),
      Math.min(hi, right.inner[d]![1]),
      1,
    ]),
    earliest: Math.min(left.earliest, right.earliest),
    dense: left.dense && right.dense,
    children: [left, right],
  }
}

function firstBefore(index: BoxIndex, box: Box, before: number): number {
  if (index.earliest >= before || !extentsMeet(index.bounds, box)) return before
  if (index.dense && isDense(box) && extentsMeet(index.inner, box)) return index.earliest
  if (index.children === undefined) {
    return commonElement(index.bounds, box) === undefined ? before : index.earliest
  }
  const [left, right] = index.children
  return firstBefore(right, box, firstBefore(left, box, before))
}

/** The first intersecting pair in first-axis sweep order. */
function firstOverlap(
  boxes: readonly { equation: number; box: Box }[],
): { kind: 'overlap'; element: number[]; equations: number[] } | undefined {
  if (boxes.length < 2) return undefined
  const sorted = [...boxes].sort((a, b) => a.box[0]![0] - b.box[0]![0] || a.equation - b.equation)
  if (!sorted.some((b, i) => i > 0 && sorted[i - 1]!.box[0]![1] >= b.box[0]![0])) {
    return undefined
  }
  const index = boxIndex(
    sorted,
    sorted.map((_, i) => i),
  )
  for (const [i, b] of sorted.entries()) {
    const j = firstBefore(index, b.box, i)
    if (j < i) {
      const a = sorted[j]!
      const element = commonElement(a.box, b.box)!
      const equations = [a.equation, b.equation].sort((x, y) => x - y)
      return { kind: 'overlap', element, equations }
    }
  }
  return undefined
}

/**
 * The first element of `space` that none of the disjoint `boxes` inside it
 * writes, when there is one. The shortfall of the slabs up to an index only
 * grows with the index, so bisection finds the first slab with a gap on each
 * axis in turn, however long the axis is.
 */
function firstUncovered(boxes: readonly Box[], space: readonly Interval[]): number[] {
  const element: number[] = []
  let crossing = boxes
  for (const [d, [first, last]] of space.entries()) {
    const target = volume(space.slice(d + 1))
    const projected = crossing.map((box) => [box[d]!, volume(box.slice(d + 1))] as const)
    let lo = first
    let hi = last
    while (lo < hi) {
      const mid = lo + Math.floor((hi - lo) / 2)
      const written = projected.reduce((sum, [axis, v]) => sum + count(axis, mid) * v, 0)
      if (written < (mid - first + 1) * target) hi = mid
      else lo = mid + 1
    }
    element.push(lo)
    crossing = crossing.filter((box) => commonIndex(box[d]!, [lo, lo, 1]) !== undefined)
  }
  return element
}

/** `u[2]`, `u[2, 3]`. */
export function elementName(variable: string, element: readonly number[]): string {
  return `${variable}[${element.join(', ')}]`
}

/** `u (whole)`, `u[9]`, `u[2..9]`, `u[1..3, 4]`, `u[1..9 step 2]`: the region an equation writes, for messages. */
export function regionName(variable: string, region: Region): string {
  if (region.kind !== 'box') return `${variable} (whole)`
  const axes = region.box.map(([lo, hi, step]) =>
    lo === hi ? `${lo}` : `${lo}..${hi}${step === 1 ? '' : ` step ${step}`}`,
  )
  return `${variable}[${axes.join(', ')}]`
}
