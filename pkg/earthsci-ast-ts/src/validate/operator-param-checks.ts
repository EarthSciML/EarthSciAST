/**
 * esm-spec §9.6.1 "A parameter the body never names": a definition without
 * `match`, and not `reference_only`, whose parameter is no string anywhere in
 * its `body` and no key of its `where` is bound at every call and never read.
 * `validate` reports each such parameter as the warning `operator_param_unread`.
 */

import { pointerToken } from '../json-pointer.js'
import type { EsmFile } from '../types.js'

/** One `operator_param_unread` finding: the `params` entry's pointer and a message. */
export interface UnreadParamSite {
  path: string
  message: string
}

const isObj = (v: unknown): v is Record<string, unknown> =>
  v !== null && typeof v === 'object' && !Array.isArray(v)

/** Every string value in `v`, at any depth (object keys excluded). */
function collectStrings(v: unknown, out: Set<string>): void {
  if (typeof v === 'string') out.add(v)
  else if (Array.isArray(v)) for (const x of v) collectStrings(x, out)
  else if (isObj(v)) for (const x of Object.values(v)) collectStrings(x, out)
}

/** The findings of one `operators` block, whose pointer is `at`. */
function blockSites(block: unknown, at: string, out: UnreadParamSite[]): void {
  if (!isObj(block)) return
  for (const [name, def] of Object.entries(block)) {
    if (!isObj(def) || 'match' in def || def.reference_only === true) continue
    const params = def.params
    if (!Array.isArray(params)) continue
    const named = new Set<string>()
    collectStrings(def.body, named)
    const where = isObj(def.where) ? def.where : {}
    params.forEach((p, i) => {
      if (typeof p !== 'string' || named.has(p) || Object.hasOwn(where, p)) return
      out.push({
        path: `${at}/${pointerToken(name)}/params/${i}`,
        message:
          `operator definition '${name}' never reads its parameter '${p}': every binding ` +
          `of it is dead; drop the parameter (esm-spec §9.6.1)`,
      })
    })
  }
}

/**
 * Every unread parameter of the document's own definitions: its top-level
 * `operators` block and each component's block under `models` and
 * `reaction_systems`, as loaded. `source` is what `validate` was given (a
 * loaded file, whose blocks live in the non-enumerable `componentTemplates`
 * sidecar, or raw JSON); `loaded` is its load.
 */
export function unreadOperatorParams(source: object, loaded: EsmFile): UnreadParamSite[] {
  const out: UnreadParamSite[] = []
  const src = source as Record<string, unknown>
  blockSites(src.operators ?? src.expression_templates, '/operators', out)
  const sidecar = loaded.componentTemplates ?? (source as EsmFile).componentTemplates ?? {}
  for (const section of ['models', 'reaction_systems'] as const) {
    const comps = src[section]
    if (!isObj(comps)) continue
    for (const [cname, comp] of Object.entries(comps)) {
      const raw = isObj(comp) ? (comp.operators ?? comp.expression_templates) : undefined
      const block = sidecar[`${section}.${cname}`] ?? raw
      blockSites(block, `/${section}/${pointerToken(cname)}/operators`, out)
    }
  }
  return out
}
