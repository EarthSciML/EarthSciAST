/**
 * Load provenance of a template expansion. The load expands every
 * `apply_operator` reference, and the elementwise lift (esm-spec §9.6.11,
 * `elementwise-lift.ts`) applies only to what came from one, so the load marks
 * the root of each expansion. The marks are kept beside the nodes, not in them, so
 * a loaded document is plain data; a walk that rebuilds a node carries its mark
 * with {@link carryTemplateOrigin}. A bare name has no identity, so its
 * containing equation or operator records the applied position instead.
 */

export interface TemplateOrigin {
  /**
   * The declared shape of each shaped variable that the dropped binding of an
   * unread parameter reads in a value position. The lift reads such a binding at
   * the cell too (esm-spec §9.6.11).
   */
  dead: string[][]
}

const bare = new WeakMap<object, ReadonlySet<number | 'rhs'>>()

export function markBareApplications(node: object, positions: Set<number | 'rhs'>): void {
  bare.set(node, positions)
}

export function bareApplications(node: object): ReadonlySet<number | 'rhs'> | undefined {
  return bare.get(node)
}

const origins = new WeakMap<object, TemplateOrigin>()

/** The marked copy of each expansion root, so equal expansions stay one object. */
const copies = new WeakMap<object, object>()

/** The origin of an expansion's root; `undefined` for any other value. */
export function templateOrigin(node: object): TemplateOrigin | undefined {
  return origins.get(node)
}

/**
 * `root` marked with `origin`. The mark goes on a copy: `root` may be an argument
 * the definition returns, which the document can also hold outside the expansion.
 */
export function markTemplateOrigin(root: object, origin: TemplateOrigin): object {
  const known = copies.get(root)
  if (known !== undefined && origin.dead.length === 0) return known
  const copy = { ...root }
  origins.set(copy, origin)
  if (origin.dead.length === 0) copies.set(root, copy)
  return copy
}

/** Give `to`, a rebuilt copy of `from`, the origin `from` carries. */
export function carryTemplateOrigin<T extends object>(from: object, to: T): T {
  const positions = bare.get(from)
  if (positions) bare.set(to, positions)
  const origin = origins.get(from)
  if (origin !== undefined) origins.set(to, origin)
  return to
}
