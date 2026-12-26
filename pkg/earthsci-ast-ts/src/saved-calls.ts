/**
 * Saving the operator calls of a loaded document (esm-spec §9.6.4 rule 5, "Load
 * preservation"). The load expands every `apply_operator` reference and keeps
 * beside each expansion the reference it came from ({@link applicationOf},
 * `template-origin.ts`). A save writes the reference wherever expanding it
 * against the definitions being saved gives exactly what the document holds
 * there. An expansion that was edited is written as it stands, with the
 * references inside it that were not.
 */

import { lowerEnumOps } from './lower-enums.js'
import {
  awaitsMount,
  COMP_KINDS,
  collectApplyNames,
  ExpressionTemplateError,
  expandApplication,
  materializeComponentBlock,
} from './lower-expression-templates.js'
import { isObject, setHidden, setOwn } from './object-utils.js'
import { isOperandField } from './operator-definitions.js'
import {
  type Application,
  applicationOf,
  bareApplication,
  literalApplications,
} from './template-origin.js'
import type { EsmFile } from './types.js'

type Registry = Record<string, unknown>

/** The references of the expressions one component's definitions apply to. */
class CallRestorer {
  /** The definitions the saved references name. */
  private registry: Registry | undefined
  private readonly images = new Map<object, { image: unknown; written: unknown } | undefined>()
  private readonly expansions = new Map<object, unknown>()
  private readonly restored = new Map<object, unknown>()

  /**
   * `block` is what the load kept of the component's definitions. A document
   * rebuilt without it (`{ ...file }`) takes the ones its expansions came from.
   */
  constructor(
    private readonly block: Registry | undefined,
    private readonly enums: unknown,
    private readonly overrides: Registry | undefined,
  ) {
    if (block) this.registry = { ...block, ...overrides }
  }

  /** `value` with each unchanged expansion in it as the reference it came from. */
  restore(value: unknown): unknown {
    if (Array.isArray(value)) return this.once(value, () => this.items(value))
    if (!isObject(value)) return value
    return this.once(value, () => this.call(value, applicationOf(value)) ?? this.members(value))
  }

  /** The definitions to write with `component`, already restored. */
  definitions(component: Record<string, unknown>, received: readonly string[]): Registry {
    if (this.block === undefined) {
      if (this.registry === undefined) return {}
      return materializeComponentBlock({ ...component, operators: this.registry }, [], received)
        .block
    }
    // A rule nothing applied is dropped, unless content yet to be mounted may
    // still match it.
    if (awaitsMount(component)) return this.registry!
    return Object.fromEntries(
      Object.entries(this.registry!).filter(([, d]) => !isObject(d) || d.match === undefined),
    )
  }

  private once(value: object, make: () => unknown): unknown {
    if (!this.restored.has(value)) this.restored.set(value, make())
    return this.restored.get(value)
  }

  private items(value: readonly unknown[]): unknown {
    const out = value.map((v) => this.restore(v))
    return out.some((v, i) => v !== value[i]) ? out : value
  }

  private members(value: Record<string, unknown>): unknown {
    const out: Record<string, unknown> = {}
    let changed = false
    const copied = new Set<unknown>()
    for (const [k, v] of Object.entries(value)) {
      // No reference may stand in another field: a range bound, a `reshape` extent.
      const r = typeof value.op !== 'string' || isOperandField(value, k) ? this.restore(v) : v
      changed ||= r !== v
      setOwn(out, k, r)
    }
    for (const { path, application } of literalApplications(value)) {
      const call = this.call(valueAt(value, path), application)
      if (call === undefined) continue
      setAt(out, path, call, copied)
      changed = true
    }
    return changed ? out : value
  }

  /** The reference to write for `current`; `undefined` when it is no longer what it expands to. */
  private call(current: unknown, application: Application | undefined): unknown {
    if (application === undefined) return undefined
    this.registry ??= { ...application.registry, ...this.overrides }
    const { call } = application
    if (!this.images.has(call)) this.images.set(call, this.expand(call))
    const known = this.images.get(call)
    return known !== undefined && sameExpansion(current, known.image) ? known.written : undefined
  }

  private expand(call: Record<string, unknown>): { image: unknown; written: unknown } | undefined {
    try {
      const image = expandApplication(call, this.registry!, this.expansions)
      // The load lowers enums after it expands (esm-spec §9.3), so those of a
      // binding are still in the reference.
      return {
        image: lowerEnumOps(image, this.enums),
        written: lowerEnumOps(call, this.enums),
      }
    } catch (e) {
      if (e instanceof ExpressionTemplateError) return undefined
      throw e
    }
  }
}

function valueAt(holder: unknown, path: readonly (string | number)[]): unknown {
  return path.reduce<unknown>(
    (at, step) =>
      typeof at === 'object' && at !== null ? (at as Record<string, unknown>)[step] : undefined,
    holder,
  )
}

/**
 * Set `value` at `path` below `holder`, copying each array on the way to it that
 * is not in `copied`, which holds the copies made so far.
 */
function setAt(
  holder: Record<string, unknown>,
  path: readonly (string | number)[],
  value: unknown,
  copied: Set<unknown>,
): void {
  let at = holder
  for (const step of path.slice(0, -1)) {
    if (!copied.has(at[step])) {
      at[step] = [...(at[step] as unknown[])]
      copied.add(at[step])
    }
    at = at[step] as Record<string, unknown>
  }
  at[path[path.length - 1]!] = value
}

/**
 * Whether two expressions are equal in structure and in the reference each part
 * came from. A pair of shared objects is read once.
 */
function sameExpansion(current: unknown, image: unknown): boolean {
  const seen = new Map<object, Set<object>>()
  const same = (a: unknown, b: unknown): boolean => {
    if (Object.is(a, b)) return true
    if (typeof a !== 'object' || typeof b !== 'object' || a === null || b === null) return a === b
    const met = seen.get(a)
    if (met?.has(b)) return true
    if (met === undefined) seen.set(a, new Set([b]))
    else met.add(b)
    if (Array.isArray(a) !== Array.isArray(b)) return false
    const [x, y] = [a, b] as Record<string, unknown>[]
    const keys = Object.keys(x!)
    if (keys.length !== Object.keys(y!).length) return false
    if (!keys.every((k) => Object.hasOwn(y!, k) && same(x![k], y![k]))) return false
    if (!same(applicationOf(a)?.call, applicationOf(b)?.call)) return false
    const [p, q] = [literalApplications(a), literalApplications(b)]
    return (
      p.length === q.length &&
      p.every(
        (l, i) =>
          l.path.join('/') === q[i]!.path.join('/') &&
          same(l.application.call, q[i]!.application.call),
      )
    )
  }
  return same(current, image)
}

/**
 * `file` as a save writes it: with the references of its unchanged expansions,
 * and each component's `componentTemplates` as its `operators`.
 */
export function withSavedCalls(file: EsmFile): EsmFile {
  const { componentTemplates, ...view } = { ...file, componentTemplates: file.componentTemplates }
  const { enums } = view as { enums?: unknown }
  const out: Record<string, unknown> = { ...view }
  const restorers = new Map<string, CallRestorer>()
  for (const section of COMP_KINDS) {
    for (const name of Object.keys(view[section] ?? {})) {
      const block = componentTemplates?.[`${section}.${name}`] as Registry | undefined
      const component = view[section]![name]
      const overrides =
        isObject(component) && isObject(component.operators) ? component.operators : undefined
      restorers.set(`${section}.${name}`, new CallRestorer(block, enums, overrides))
    }
  }
  // The names of the references in the transforms each component receives, whose
  // definitions those are (esm-spec §10.4).
  const received = new Map<CallRestorer, string[]>()
  if (Array.isArray(view.coupling)) {
    out.coupling = view.coupling.map((entry) => {
      if (entry.type !== 'variable_map' || typeof entry.to !== 'string') return entry
      const owner = entry.to.split('.', 1)[0]!
      const restorer =
        restorers.get(`models.${owner}`) ?? restorers.get(`reaction_systems.${owner}`)
      const saved = (restorer?.restore(entry) ?? entry) as typeof entry
      if (restorer !== undefined) {
        const names = received.get(restorer) ?? []
        received.set(restorer, collectApplyNames(saved.transform, names))
      }
      // A string is a named transform; an expansion to a name is an expression.
      if (typeof saved.transform !== 'string' || !bareApplication(entry, 'transform')) return saved
      return { ...saved, transform: { op: '+', args: [saved.transform] } }
    }) as EsmFile['coupling']
  }
  for (const section of COMP_KINDS) {
    const components = view[section]
    if (!isObject(components)) continue
    const saved: Record<string, unknown> = {}
    for (const [name, component] of Object.entries(components)) {
      const restorer = restorers.get(`${section}.${name}`)!
      let restored = restorer.restore(component)
      if (isObject(restored)) {
        const definitions = restorer.definitions(restored, received.get(restorer) ?? [])
        if (Object.keys(definitions).length > 0) {
          restored = {
            ...restored,
            operators: { ...definitions, ...(restored.operators as object) },
          }
        }
      }
      setOwn(saved, name, restored)
    }
    out[section] = saved
  }
  return out as unknown as EsmFile
}

/**
 * `edited` with the operator definitions the loads of `sources` kept for its
 * components (`EsmFile.componentTemplates`, which a spread drops). A later
 * source wins, as its components do.
 */
export function keepDefinitions(edited: EsmFile, ...sources: EsmFile[]): EsmFile {
  const kept: Record<string, unknown> = {}
  for (const source of sources) {
    for (const section of ['models', 'reaction_systems'] as const) {
      for (const [name, component] of Object.entries(source[section] ?? {})) {
        const key = `${section}.${name}`
        if (edited[section]?.[name] !== component) continue
        const block = source.componentTemplates?.[key]
        if (block === undefined) delete kept[key]
        else kept[key] = block
      }
    }
  }
  if (Object.keys(kept).length > 0) setHidden(edited, 'componentTemplates', kept)
  return edited
}
