/**
 * The coupling transforms a component receives (esm-spec §10.4), and how they
 * reach a component that is mounted from another file.
 */

import { collectApplyNames, lowerExpressionTemplates } from './lower-expression-templates.js'

/** A `variable_map` coupling entry whose `transform` is an expression. */
interface ExpressionTransform {
  type: 'variable_map'
  to: string
  transform: unknown
}

function isObject(x: unknown): x is Record<string, unknown> {
  return x !== null && typeof x === 'object' && !Array.isArray(x)
}

function firstSegment(ref: string): string {
  return ref.split('.', 1)[0]!
}

/** Each expression transform of a document's `coupling`, with its receiving component. */
function expressionTransforms(
  coupling: unknown,
): { entry: ExpressionTransform; receiver: string }[] {
  return (Array.isArray(coupling) ? (coupling as unknown[]) : [])
    .filter(
      (entry) =>
        isObject(entry) &&
        entry.type === 'variable_map' &&
        isObject(entry.transform) &&
        typeof entry.to === 'string',
    )
    .map((entry) => {
      const transform = entry as ExpressionTransform
      return { entry: transform, receiver: firstSegment(transform.to) }
    })
}

/**
 * What a component being mounted receives from the coupling of the documents
 * that mount it.
 */
export class ReceivedTransforms {
  static readonly NONE = new ReceivedTransforms()

  private constructor(
    /** The transforms the component resolves, in place; `path` is `to` below the component. */
    private readonly transforms: readonly { path: string; entry: ExpressionTransform }[] = [],
    /**
     * Whether a `coupling_import` binds the component. The library's edges are
     * expanded at flatten and their transforms resolve there, so the component
     * keeps every definition it can be asked for.
     */
    readonly library: boolean = false,
    /**
     * The transforms an enclosing component receives. It resolves them, against
     * a registry this component's definitions join.
     */
    private readonly reads: readonly unknown[] = [],
  ) {}

  /** What the top-level component `name` receives from `coupling`. */
  static of(coupling: unknown, name: string): ReceivedTransforms {
    const transforms = expressionTransforms(coupling)
      .filter(({ receiver }) => receiver === name)
      .map(({ entry }) => ({ path: entry.to.slice(name.length), entry }))
    const library = (Array.isArray(coupling) ? (coupling as unknown[]) : []).some(
      (entry) =>
        isObject(entry) &&
        entry.type === 'coupling_import' &&
        isObject(entry.bind) &&
        Object.values(entry.bind).some((v) => typeof v === 'string' && firstSegment(v) === name),
    )
    return new ReceivedTransforms(transforms, library)
  }

  /** The coupling entries whose transforms the component resolves. */
  get entries(): ExpressionTransform[] {
    return this.transforms.map(({ entry }) => entry)
  }

  /** Every transform that may read the component's definitions. */
  private get expressions(): unknown[] {
    return [...this.reads, ...this.entries.map((entry) => entry.transform)]
  }

  /** What the component's subsystem `name` receives. */
  below(name: string): ReceivedTransforms {
    const transforms = this.transforms
      .filter(({ path }) => path.startsWith(`.${name}.`))
      .map(({ path, entry }) => ({ path: path.slice(name.length + 1), entry }))
    return new ReceivedTransforms(transforms, this.library, this.expressions)
  }

  /**
   * The names of `definitions` the transforms ask for: those they reference, or
   * all of them for a component a `coupling_import` binds.
   */
  asked(definitions: unknown): string[] {
    const names: string[] = []
    for (const transform of this.expressions) collectApplyNames(transform as never, names)
    if (this.library && isObject(definitions)) names.push(...Object.keys(definitions))
    return names
  }

  /**
   * The mounted leaf `leaf` lowered with these transforms as entries its
   * component `name` receives, each left in the mounting document as that
   * lowering wrote it. The leaf's own coupling is not its component's to
   * resolve.
   */
  lowerLeaf<T extends object>(leaf: T, name: string): T {
    if (this.transforms.length === 0) return lowerExpressionTemplates(leaf)
    const coupling = this.transforms.map(({ path, entry }) => ({ ...entry, to: name + path }))
    const lowered = lowerExpressionTemplates({ ...leaf, coupling })
    this.transforms.forEach(({ entry }, i) => {
      entry.transform = lowered.coupling[i]!.transform
    })
    const own = (leaf as { coupling?: unknown }).coupling
    return { ...lowered, coupling: own } as T
  }
}
