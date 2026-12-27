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

const argumentArrays = new WeakSet<object>()
const argumentCopies = new WeakMap<object, object>()

/** Whether `node` is an array-valued `faq` that an argument put into an expansion. */
export function isArgumentArray(node: object): boolean {
  return argumentArrays.has(node)
}

/** The copy of `node` that {@link isArgumentArray} holds for; equal nodes stay one object. */
export function markArgumentArray<T extends object>(node: T): T {
  if (argumentArrays.has(node)) return node
  let copy = argumentCopies.get(node) as T | undefined
  if (copy === undefined) {
    copy = carryTemplateOrigin(node, { ...node })
    argumentArrays.add(copy)
    argumentCopies.set(node, copy)
  }
  return copy
}

/** The reference form of an expanded `variable_map` transform. */
interface TransformSource {
  to: unknown
  call: unknown
  /** {@link fingerprint} of the expansion as the load returned it. */
  expanded: string
}

const sources = new WeakMap<object, TransformSource>()

/** Keep `call`, the reference form of the transform the loaded coupling `entry` holds expanded. */
export function rememberTransformSource(
  entry: { to?: unknown; transform?: unknown },
  call: unknown,
): void {
  sources.set(entry, { to: entry.to, call, expanded: fingerprint(entry) })
}

/**
 * The transform the coupling `entry` was loaded with, in reference form;
 * `undefined` when it held no reference or was changed since.
 */
export function transformSource(entry: { to?: unknown; transform?: unknown }): unknown {
  const source = sources.get(entry)
  if (source === undefined || source.to !== entry.to) return undefined
  return source.expanded === fingerprint(entry) ? source.call : undefined
}

/**
 * A text equal for two entries exactly when their transforms are equal in
 * structure and in the origin of every node. A subtree is read once, however
 * many places share it.
 */
function fingerprint(entry: { transform?: unknown }): string {
  const seen = new Map<object, number>()
  const ids = new Map<string, number>()
  const visit = (v: unknown): string => {
    if (typeof v !== 'object' || v === null) return JSON.stringify(v) ?? 'undefined'
    let id = seen.get(v)
    if (id === undefined) {
      const fields = Object.entries(v).map(([k, x]) => `${JSON.stringify(k)}:${visit(x)}`)
      const marks = [origins.get(v), [...(bare.get(v) ?? [])], argumentArrays.has(v)]
      const text = `${Array.isArray(v)}{${fields.join()}}${JSON.stringify(marks)}`
      id = ids.get(text) ?? ids.size
      ids.set(text, id)
      seen.set(v, id)
    }
    return `#${id}`
  }
  const root = visit(entry.transform)
  const mark = JSON.stringify(bare.get(entry)?.get('transform'))
  return [...ids.keys(), root, mark].join('\n')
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
  if (argumentArrays.has(from)) argumentArrays.add(to)
  const source = sources.get(from)
  if (source !== undefined) sources.set(to, source)
  return to
}
