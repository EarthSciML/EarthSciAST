/**
 * Load-time index-set extents and the inline-array shape match (esm-spec §6.3).
 *
 * Inline array data (a shaped variable's `default`, an inline test's
 * `parameter_overrides` / `initial_conditions` value) and an assertion's
 * `coords` (§6.6.5 convention 1) are checked against the extents of the
 * declared shape. `validate()` decides a check only on axes whose extent is
 * known at load; any other axis is the build's (or the inline-test runner's) to
 * decide, with the same code.
 */

import { numericValue } from '../numeric-literal.js'

type JsonObject = Record<string, unknown>

function isObject(value: unknown): value is JsonObject {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/** Every string leaf of a `size` expression: the metaparameters it names. */
function namesIn(value: unknown, out: Set<string>): Set<string> {
  if (typeof value === 'string') out.add(value)
  else if (Array.isArray(value)) for (const v of value) namesIn(v, out)
  else if (isObject(value)) for (const v of Object.values(value)) namesIn(v, out)
  return out
}

/**
 * The index sets with a load-time extent, mapped to it (esm-spec §6.3): an
 * `interval` whose `size` is an integer after the §9.7.6 close, unless its
 * authored `size` names a metaparameter some data source's `extent` binds
 * (§8.9.4, where the count arrives at build), or a `categorical` set (its member
 * count). `derived`, `ragged` and undeclared sets are absent.
 *
 * @param esmFile - the loaded document, whose sizes are already folded
 * @param authored - the document as written, which still holds each `size`
 *   expression and every data source's `extent`
 */
export function loadTimeExtents(esmFile: object, authored: object): Map<string, number> {
  const raw = authored as JsonObject
  const extentBound = new Set<string>()
  for (const source of Object.values(isObject(raw.data_sources) ? raw.data_sources : {})) {
    const extent = isObject(source) ? source.extent : undefined
    if (isObject(extent) && typeof extent.metaparameter === 'string') {
      extentBound.add(extent.metaparameter)
    }
  }
  const authoredSets = isObject(raw.index_sets) ? raw.index_sets : {}
  const sizedAtBuild = (name: string): boolean => {
    const decl = authoredSets[name]
    if (!isObject(decl) || extentBound.size === 0) return false
    return [...namesIn(decl.size, new Set())].some((n) => extentBound.has(n))
  }

  const out = new Map<string, number>()
  const sets = (esmFile as JsonObject).index_sets
  for (const [name, decl] of Object.entries(isObject(sets) ? sets : {})) {
    if (!isObject(decl)) continue
    if (decl.kind === 'interval') {
      const size = numericValue(decl.size)
      if (size !== undefined && Number.isInteger(size) && !sizedAtBuild(name)) out.set(name, size)
    } else if (decl.kind === 'categorical' && Array.isArray(decl.members)) {
      out.set(name, decl.members.length)
    }
  }
  return out
}

/** The load-time extent of every axis of `shape`, or `undefined` when any axis has none. */
export function shapeExtents(
  shape: readonly string[],
  extents: ReadonlyMap<string, number>,
): number[] | undefined {
  const out: number[] = []
  for (const axis of shape) {
    const n = extents.get(axis)
    if (n === undefined) return undefined
    out.push(n)
  }
  return out
}

/** The nesting depth of `value` read down its first entries (a number is 0). */
function leadingRank(value: unknown): number {
  let rank = 0
  for (let v = value; Array.isArray(v); v = v.length > 0 ? v[0] : undefined) rank++
  return rank
}

/** Whether every array at each depth has the length of its siblings, leaves all at one depth. */
function isRectangular(value: unknown, rank: number): boolean {
  let level: unknown[] = [value]
  for (let depth = 0; depth < rank; depth++) {
    if (!level.every(Array.isArray)) return false
    const arrays = level as unknown[][]
    const len = arrays[0].length
    if (!arrays.every((a) => a.length === len)) return false
    level = arrays.flat()
  }
  return level.every((leaf) => numericValue(leaf) !== undefined)
}

/**
 * Why inline array `value` does not match `shape` with `extents`, or
 * `undefined` when it does: every array at nesting depth k holds exactly
 * `extents[k]` entries and every entry at depth `rank(shape)` is a number
 * (esm-spec §6.3). The reason names the first fault: a wrong rank, a ragged
 * array, or a wrong extent.
 */
export function inlineArrayShapeFault(
  value: unknown,
  shape: readonly string[],
  extents: readonly number[],
): string | undefined {
  const matches = (v: unknown, depth: number): boolean =>
    depth === extents.length
      ? numericValue(v) !== undefined
      : Array.isArray(v) && v.length === extents[depth] && v.every((e) => matches(e, depth + 1))
  if (matches(value, 0)) return undefined
  const shown = `[${shape.join(', ')}]`
  const rank = leadingRank(value)
  if (rank !== shape.length) {
    return `inline array data has rank ${rank} but the declared shape ${shown} has rank ${shape.length}`
  }
  if (!isRectangular(value, rank)) {
    return `inline array data is ragged; it does not match the declared shape ${shown} with extents [${extents.join(', ')}]`
  }
  let v: unknown = value
  for (let depth = 0; depth < extents.length; depth++) {
    const got = (v as unknown[]).length
    if (got !== extents[depth]) {
      return `inline array data has extent ${got} on axis '${shape[depth]}' but the declared extent is ${extents[depth]}`
    }
    v = (v as unknown[])[0]
  }
  return `inline array data does not match the declared shape ${shown} with extents [${extents.join(', ')}]`
}
