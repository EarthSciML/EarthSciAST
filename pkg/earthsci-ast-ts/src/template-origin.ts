/**
 * Load provenance of a template expansion. The load expands every
 * `apply_operator` reference, and the elementwise lift (esm-spec §9.6.11,
 * `elementwise-lift.ts`) applies only to what came from one, so the load marks
 * the root of each expansion. The marks are kept beside the nodes, not in them, so
 * a loaded document is plain data; a walk that rebuilds a node carries its mark
 * with {@link carryTemplateOrigin}. A bare name has no identity, so what holds
 * it (an operator node, an equation, a contribution, a coupling entry) records
 * the position instead ({@link markBareApplication}).
 */

export interface TemplateOrigin {
  /**
   * The declared shape of each shaped variable that the dropped binding of an
   * unread parameter reads in a value position. The lift reads such a binding at
   * the cell too (esm-spec §9.6.11).
   */
  dead: string[][]
}

/** Where an owner holds an expression: an operand's index, or a member's name. */
type Position = number | 'lhs' | 'rhs' | 'expr' | 'transform'

const bare = new WeakMap<object, Map<Position, TemplateOrigin>>()
const shared = new WeakSet<Map<Position, TemplateOrigin>>()

/** `owner`, with the bare name it holds at `position` marked as an expansion of `origin`. */
export function markBareApplication<T extends object>(
  owner: T,
  position: Position,
  origin: TemplateOrigin | undefined,
): T {
  if (origin === undefined) return owner
  let positions = bare.get(owner)
  if (!positions || shared.has(positions)) {
    positions = new Map(positions)
    bare.set(owner, positions)
  }
  positions.set(position, origin)
  return owner
}

/** The origin of the bare name `owner` holds at `position`, if an application expanded to it. */
export function bareApplication(owner: object, position: Position): TemplateOrigin | undefined {
  return bare.get(owner)?.get(position)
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
  const copy = carryTemplateOrigin(root, { ...root })
  const inner = origins.get(root)
  if (inner !== undefined) origin = { dead: [...inner.dead, ...origin.dead] }
  origins.set(copy, origin)
  if (origin.dead.length === 0) copies.set(root, copy)
  return copy
}

/** Give `to`, a rebuilt copy of `from`, the origin `from` carries. */
export function carryTemplateOrigin<T extends object>(from: object, to: T): T {
  const positions = bare.get(from)
  if (positions) {
    shared.add(positions)
    bare.set(to, positions)
  }
  const origin = origins.get(from)
  if (origin !== undefined) origins.set(to, origin)
  return to
}
