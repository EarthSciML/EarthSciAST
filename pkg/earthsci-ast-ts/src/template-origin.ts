/**
 * Load provenance of a template expansion. The load expands every
 * `apply_operator` reference, and the elementwise lift (esm-spec §9.6.11,
 * `elementwise-lift.ts`) applies only to what came from one, so the load marks
 * the root of each expansion. The marks are kept beside the nodes, not in them, so
 * a loaded document is plain data; a walk that rebuilds a node carries its mark
 * with {@link carryTemplateOrigin}. A bare name has no identity, so what holds
 * it (an operator node, an equation, a contribution, a coupling entry) records
 * the position instead ({@link markBareApplication}). Beside the origin the load
 * keeps the reference itself, for a save ({@link applicationOf},
 * {@link literalApplications}).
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

/** Whether two references name one definition and bind the same values. */
function sameCall(a: Record<string, unknown>, b: Record<string, unknown>): boolean {
  const [x, y] = [a.bindings ?? {}, b.bindings ?? {}] as Record<string, unknown>[]
  const params = Object.keys(x!)
  return (
    a.name === b.name &&
    params.length === Object.keys(y!).length &&
    params.every((p) => x![p] === y![p])
  )
}

/**
 * `root` marked with `origin` and `application`. The marks go on a copy: `root`
 * may be an argument the definition returns, which the document can also hold
 * outside the expansion.
 */
export function markTemplateOrigin(
  root: object,
  origin: TemplateOrigin,
  application: Application,
): object {
  const known = copies.get(root)
  if (
    known !== undefined &&
    origin.dead.length === 0 &&
    sameCall(applications.get(known)!.call, application.call)
  )
    return known
  const copy = carryTemplateOrigin(root, { ...root })
  const inner = origins.get(root)
  if (inner !== undefined) origin = { dead: [...inner.dead, ...origin.dead] }
  origins.set(copy, origin)
  applications.set(copy, application)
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

/** The reference an expansion came from. */
export interface Application {
  readonly call: Record<string, unknown>
  /** The definitions it was expanded against. */
  readonly registry: Record<string, unknown>
}

/** An application that expanded to a name or a number, by where its holder has it. */
export interface LiteralApplication {
  /** The member of the holder, then the indices of the lists down to the literal. */
  readonly path: readonly (string | number)[]
  readonly application: Application
}

const applications = new WeakMap<object, Application>()
const literals = new WeakMap<object, readonly LiteralApplication[]>()

/** The application `node` is the root of the expansion of, for a save (`saved-calls.ts`). */
export function applicationOf(node: object): Application | undefined {
  return applications.get(node)
}

/** The applications that expanded to a literal `owner` holds. */
export function literalApplications(owner: object): readonly LiteralApplication[] {
  return literals.get(owner) ?? []
}

/** `owner`, with the literals in it that applications expanded to. */
export function markLiteralApplications(owner: object, found: readonly LiteralApplication[]): void {
  if (found.length > 0) literals.set(owner, found)
}

/** Give the coupling entry `to` the transform of `from`, with its provenance. */
export function moveTransform(from: { transform?: unknown }, to: { transform?: unknown }): void {
  to.transform = from.transform
  markBareApplication(to, 'transform', bareApplication(from, 'transform'))
  literals.set(to, literalApplications(from))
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
  const application = applications.get(from)
  if (application !== undefined) applications.set(to, application)
  const found = literals.get(from)
  if (found !== undefined) literals.set(to, found)
  return to
}
