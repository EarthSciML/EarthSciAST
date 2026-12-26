/**
 * Coupling-library files and `coupling_import` role binding (esm-spec §10.9–§10.11).
 *
 * A *coupling-library file* is a document whose payload is a top-level
 * `coupling_roles` map plus a role-scoped `coupling` array. An assembly reuses
 * it with a `{ type: "coupling_import", ref, bind }` coupling entry: at flatten
 * the import expands into concrete `variable_map` / `couple` / `operator_compose`
 * / `event` edges by substituting the bound actual component for every
 * role-named top-level segment (the §10.10.2 occurrence surface).
 *
 * Expansion runs *inside* flatten (esm-spec §10.10.3), after subsystem mounting
 * (which happens at load, §2.1b) and before the coupling-rule step, so every
 * `bind` target resolves against fully-mounted components. The `coupling_import`
 * source entry is preserved for round-trip; only the flattened system carries
 * the expanded edges.
 */

import type { EsmFile, CouplingEntry, CouplingImport, Expression } from './types.js'
import type { StructuralError } from './validate/types.js'
import { EXPRESSION_CHILD_KEYS } from './expression.js'
import { numericValue } from './numeric-literal.js'
import { deepClone, isObject } from './object-utils.js'
import { decodeDocument, expandRefEnv, isRemoteRef, joinPath } from './path-utils.js'
import { classifyStdRef, readStdRef } from './stdlib.js'
import { ERROR_CODES, EsmDiagnosticError } from './errors.js'
import {
  EsmMachineryError,
  expandDocument,
  subsystemAt,
  writtenSubsystem,
} from './lower-expression-templates.js'
import { CalledBodies, declaredNames } from './called-bodies.js'
import { prepareDocumentOps } from './parse.js'

/**
 * The `coupling` entry `type` tag identifying a coupling-library import
 * (esm-spec §10.10). Used both to detect imports in an assembly and to reject a
 * nested import inside a library edge (§10.9 forbids layering).
 */
const COUPLING_IMPORT_TYPE = 'coupling_import'

/** Payload keys a coupling-library file MUST NOT declare (esm-spec §10.9). */
const LIBRARY_FORBIDDEN_KEYS = [
  'models',
  'reaction_systems',
  'data_sources',
  'domain',
  'index_sets',
  'metaparameters',
  'operators',
] as const

/** Coupling-entry types a library edge MAY carry (esm-spec §10.9). */
const ROLE_BEARING_TYPES = new Set(['variable_map', 'couple', 'operator_compose', 'event'])

/** Options controlling how `coupling_import` refs are resolved at flatten. */
export interface CouplingImportOptions {
  /** Directory the import `ref`s resolve against. Defaults to '.'. */
  basePath?: string
  /**
   * Resolve a `ref` string to a parsed coupling-library document. Defaults to a
   * synchronous Node `fs` reader. Tests may supply an in-memory resolver.
   */
  loadRef?: (ref: string, basePath: string) => unknown
}

/**
 * True when `raw` has the coupling-library-file FORM (top-level
 * `coupling_roles`, esm-spec §10.9). Presence of that key is the sole positive
 * identifier of the file kind; payload purity is checked separately.
 */
export function isCouplingLibraryDoc(raw: unknown): boolean {
  return isObject(raw) && 'coupling_roles' in raw
}

// ---------------------------------------------------------------------------
// Reference rewriting — the §10.10.2 occurrence surface
// ---------------------------------------------------------------------------

type RefFn = (ref: string) => string

function headSegment(ref: string): string {
  const dot = ref.indexOf('.')
  return dot === -1 ? ref : ref.slice(0, dot)
}

/**
 * Replace the top-level segment of a scoped reference with its bound actual.
 * `"Fuel.w_0"` under `{ Fuel: "FuelModelLookup" }` → `"FuelModelLookup.w_0"`;
 * a dotted bind value (`{ Fuel: "Parent.Child" }`) → `"Parent.Child.w_0"`.
 * A segment not in `bind` is returned unchanged (e.g. bare `"t"`, literals).
 */
function rewriteScopedRef(ref: string, bind: Record<string, string>): string {
  const head = headSegment(ref)
  const actual = bind[head]
  return actual === undefined ? ref : actual + ref.slice(head.length)
}

/**
 * Map a string array's elements through `fn`, passing any non-string element
 * (never a valid role ref) through untouched — mirrors the per-element `typeof
 * === 'string'` guards on the scalar ref fields, so a malformed array cannot
 * feed a non-string into a ref function.
 */
function mapStringRefs(arr: readonly unknown[], fn: RefFn): unknown[] {
  return arr.map((s) => (typeof s === 'string' ? fn(s) : s))
}

/** Rewrite every scoped reference inside an Expression tree, mutating in place. */
function rewriteExprInPlace(expr: unknown, fn: RefFn): unknown {
  if (numericValue(expr as Expression) !== undefined) return expr
  if (typeof expr === 'string') return fn(expr)
  if (!isObject(expr)) return expr
  const node = expr
  for (const field of EXPRESSION_CHILD_KEYS) {
    const child = node[field]
    if (field === 'bindings') {
      if (isObject(child)) {
        for (const name of Object.keys(child)) child[name] = rewriteExprInPlace(child[name], fn)
      }
    } else if (Array.isArray(child)) {
      node[field] = child.map((value) => rewriteExprInPlace(value, fn))
    } else if (child !== undefined) {
      node[field] = rewriteExprInPlace(child, fn)
    }
  }
  return node
}

/**
 * Apply `structFn` to every ref of a coupling entry that is ALWAYS a role site
 * (`systems[]`, `from`/`to`) and `exprFn` to every ref that is a role site
 * only when SCOPED (esm-spec §10.10.2): the strings inside its Expression
 * fields, each `translate` key and value, and an event affect's left side. A
 * bare translate endpoint (`"O3"`) and the `_var` placeholder carry no
 * top-level system segment, so `exprFn` must pass a dotless ref through.
 * Mutates `entry` in place (callers pass a clone). Its read-only twin
 * {@link forEachEntryRef} MUST visit the same occurrence set.
 */
function rewriteEntryInPlace(entry: Record<string, unknown>, structFn: RefFn, exprFn: RefFn): void {
  switch (entry.type) {
    case 'variable_map':
      if (typeof entry.from === 'string') entry.from = structFn(entry.from)
      if (typeof entry.to === 'string') entry.to = structFn(entry.to)
      if (isObject(entry.transform)) entry.transform = rewriteExprInPlace(entry.transform, exprFn)
      break

    case 'couple':
      if (Array.isArray(entry.systems)) entry.systems = mapStringRefs(entry.systems, structFn)
      if (isObject(entry.connector) && Array.isArray(entry.connector.equations)) {
        for (const eq of entry.connector.equations as unknown[]) {
          if (!isObject(eq)) continue
          if (typeof eq.from === 'string') eq.from = structFn(eq.from)
          if (typeof eq.to === 'string') eq.to = structFn(eq.to)
          if (eq.expression !== undefined) eq.expression = rewriteExprInPlace(eq.expression, exprFn)
        }
      }
      break

    case 'operator_compose':
      if (Array.isArray(entry.systems)) entry.systems = mapStringRefs(entry.systems, structFn)
      if (isObject(entry.translate)) {
        const next: Record<string, unknown> = {}
        for (const [k, v] of Object.entries(entry.translate)) {
          const nk = exprFn(k)
          if (typeof v === 'string') next[nk] = exprFn(v)
          else if (isObject(v)) {
            const vv = { ...v }
            if (typeof vv.var === 'string') vv.var = exprFn(vv.var)
            next[nk] = vv
          } else next[nk] = v
        }
        entry.translate = next
      }
      break

    case 'event': {
      if (Array.isArray(entry.conditions)) {
        entry.conditions = (entry.conditions as unknown[]).map((c) => rewriteExprInPlace(c, exprFn))
      }
      const rewriteAffect = (a: unknown): unknown => {
        if (!isObject(a)) return a
        if (typeof a.lhs === 'string') a.lhs = exprFn(a.lhs)
        if (a.rhs !== undefined) a.rhs = rewriteExprInPlace(a.rhs, exprFn)
        return a
      }
      if (Array.isArray(entry.affects))
        entry.affects = (entry.affects as unknown[]).map(rewriteAffect)
      if (Array.isArray(entry.affect_neg)) {
        entry.affect_neg = (entry.affect_neg as unknown[]).map(rewriteAffect)
      }
      if (
        isObject(entry.trigger) &&
        entry.trigger.type === 'condition' &&
        entry.trigger.expression !== undefined
      ) {
        entry.trigger.expression = rewriteExprInPlace(entry.trigger.expression, exprFn)
      }
      // NOTE: no `functional_affect` / `discrete_parameters` rewriting. Both are
      // gone at 1.0.0 — parameter mutation moved onto the parameter's own
      // `update`, and an event affects UNKNOWNS only — so an entry carrying
      // either is schema-invalid and never reaches this rewrite.
      break
    }
  }
}

/** A read-only callback receiving one scoped reference. */
type RefVisit = (ref: string) => void

/**
 * Read-only twin of {@link rewriteExprInPlace}: visit every scoped-reference
 * string inside an Expression tree without mutating it.
 */
function forEachExprRef(expr: unknown, visit: RefVisit): void {
  if (numericValue(expr as Expression) !== undefined) return
  if (typeof expr === 'string') {
    visit(expr)
    return
  }
  if (!isObject(expr)) return
  for (const field of EXPRESSION_CHILD_KEYS) {
    const child = expr[field]
    if (field === 'bindings') {
      if (isObject(child)) {
        for (const value of Object.values(child)) forEachExprRef(value, visit)
      }
    } else if (Array.isArray(child)) {
      for (const value of child) forEachExprRef(value, visit)
    } else {
      forEachExprRef(child, visit)
    }
  }
}

/**
 * Read-only twin of {@link rewriteEntryInPlace}: visit every structural ref
 * (`structVisit`) and every Expression-embedded ref (`exprVisit`) of a coupling
 * entry WITHOUT cloning or mutating it. Its traversal is kept in lockstep with
 * `rewriteEntryInPlace` so both agree on which occurrences are §10.10.2 role
 * sites; only this read path is needed to enumerate the roles an edge names.
 */
function forEachEntryRef(
  entry: Record<string, unknown>,
  structVisit: RefVisit,
  exprVisit: RefVisit,
): void {
  const visitSystems = (arr: readonly unknown[]) => {
    for (const s of arr) if (typeof s === 'string') structVisit(s)
  }
  switch (entry.type) {
    case 'variable_map':
      if (typeof entry.from === 'string') structVisit(entry.from)
      if (typeof entry.to === 'string') structVisit(entry.to)
      if (isObject(entry.transform)) forEachExprRef(entry.transform, exprVisit)
      break

    case 'couple':
      if (Array.isArray(entry.systems)) visitSystems(entry.systems)
      if (isObject(entry.connector) && Array.isArray(entry.connector.equations)) {
        for (const eq of entry.connector.equations as unknown[]) {
          if (!isObject(eq)) continue
          if (typeof eq.from === 'string') structVisit(eq.from)
          if (typeof eq.to === 'string') structVisit(eq.to)
          if (eq.expression !== undefined) forEachExprRef(eq.expression, exprVisit)
        }
      }
      break

    case 'operator_compose':
      if (Array.isArray(entry.systems)) visitSystems(entry.systems)
      if (isObject(entry.translate)) {
        for (const [k, v] of Object.entries(entry.translate)) {
          exprVisit(k)
          if (typeof v === 'string') exprVisit(v)
          else if (isObject(v) && typeof v.var === 'string') exprVisit(v.var)
        }
      }
      break

    case 'event': {
      if (Array.isArray(entry.conditions)) {
        for (const c of entry.conditions) forEachExprRef(c, exprVisit)
      }
      const visitAffect = (a: unknown): void => {
        if (!isObject(a)) return
        if (typeof a.lhs === 'string') exprVisit(a.lhs)
        if (a.rhs !== undefined) forEachExprRef(a.rhs, exprVisit)
      }
      if (Array.isArray(entry.affects)) entry.affects.forEach(visitAffect)
      if (Array.isArray(entry.affect_neg)) entry.affect_neg.forEach(visitAffect)
      if (
        isObject(entry.trigger) &&
        entry.trigger.type === 'condition' &&
        entry.trigger.expression !== undefined
      ) {
        forEachExprRef(entry.trigger.expression, exprVisit)
      }
      // See the rewrite twin above: `functional_affect` and
      // `discrete_parameters` no longer exist to visit.
      break
    }
  }
}

/**
 * Collect the top-level role segments a library edge references. Structural
 * ref fields (`systems[]`, `from`/`to`) always name a role; Expression strings,
 * translate keys and values, and event affect left sides name a role only when
 * they are scoped references (contain a dot). A bare operand like `"t"`, a bare
 * translate endpoint like `"O3"` and the `_var` placeholder name no role, so
 * they neither need declaring nor count as a use of one (esm-spec §10.10.2).
 * Purely READS the edge (no clone, no mutation) via {@link forEachEntryRef}.
 */
export function collectRoleSegments(edge: unknown): Set<string> {
  const seen = new Set<string>()
  if (!isObject(edge)) return seen
  forEachEntryRef(
    edge,
    (ref) => {
      seen.add(headSegment(ref))
    },
    (ref) => {
      if (ref.includes('.')) seen.add(headSegment(ref))
    },
  )
  return seen
}

// ---------------------------------------------------------------------------
// Ref loading (synchronous)
//
// Path joining + remote-ref detection are the shared `./path-utils.js` helpers
// (`joinPath`, `isRemoteRef`). The synchronous file read stays LOCAL rather
// than delegating to path-utils' `readFileSyncNode`: its two failure paths
// below emit coupling-specific `coupling_import_unresolved` diagnostics (the
// "unavailable environment" and "file not found" wordings), which are distinct
// from the generic reader throw and are part of the coupling contract.
//
// Delta from the removed local `joinPath`: coupling's third variant stripped
// ALL trailing slashes and returned a bare `ref` on an empty base, whereas the
// shared form collapses a single trailing slash and returns `/ref` on an empty
// base. They agree for every basePath this resolver is handed ('.', a real
// directory) and diverge only on multi-slash / empty bases, which never occur
// here — so the shared form is adopted.
// ---------------------------------------------------------------------------

/**
 * Read a coupling library's text in the format `location`'s extension names
 * (esm-spec §1.2.1: Markdown, Typst or JSON) and apply the document wire
 * boundary. A refused read is `coupling_import_unresolved`, except a removed
 * operator, which keeps its own code.
 */
function parseCouplingLibrary(location: string, content: string): unknown {
  let raw: unknown
  try {
    raw = decodeDocument(content, location)
  } catch (e) {
    if (e instanceof EsmDiagnosticError && e.code === ERROR_CODES.REMOVED_OP) throw e
    throw new EsmMachineryError(
      ERROR_CODES.COUPLING_IMPORT_UNRESOLVED,
      `coupling-library ref '${location}' did not parse: ${e instanceof Error ? e.message : String(e)}`,
    )
  }
  // A coupling library is a document too — same wire boundary as the root
  // (docs/content/rfcs/faq-node-rename.md §5.2). OUTSIDE the try above, so a
  // `removed_op` / `faq_version_too_old` is not rebranded as a parse error.
  prepareDocumentOps(raw)
  return raw
}

function defaultLoadRef(ref: string, basePath: string): unknown {
  if (isRemoteRef(ref)) {
    throw new EsmMachineryError(
      ERROR_CODES.COUPLING_IMPORT_UNRESOLVED,
      `remote coupling_import ref '${ref}' cannot be loaded synchronously; download the file and import it by local path`,
    )
  }
  const proc = (globalThis as { process?: { getBuiltinModule?: (id: string) => unknown } }).process
  const getBuiltin = proc?.getBuiltinModule
  if (typeof getBuiltin !== 'function') {
    throw new EsmMachineryError(
      ERROR_CODES.COUPLING_IMPORT_UNRESOLVED,
      `synchronous file access is unavailable in this environment; supply CouplingImportOptions.loadRef (ref '${ref}')`,
    )
  }
  const fs = getBuiltin.call(proc, 'node:fs') as {
    readFileSync: (p: string, enc: string) => string
  }
  const path = joinPath(basePath, ref)
  let content: string
  try {
    content = fs.readFileSync(path, 'utf8')
  } catch (e) {
    throw new EsmMachineryError(
      ERROR_CODES.COUPLING_IMPORT_UNRESOLVED,
      `coupling-library file not found or unreadable: ${path} (from ref '${ref}'): ${e instanceof Error ? e.message : String(e)}`,
    )
  }
  return parseCouplingLibrary(path, content)
}

// ---------------------------------------------------------------------------
// Library validation + expansion
// ---------------------------------------------------------------------------

/** Enforce top-level payload purity both at load and at a coupling_import. */
export function rejectImpureCouplingLibrary(doc: unknown, ref = '<root>'): void {
  if (!isObject(doc) || !isCouplingLibraryDoc(doc)) return
  for (const k of LIBRARY_FORBIDDEN_KEYS) {
    if (k in doc) {
      throw new EsmMachineryError(
        ERROR_CODES.COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
        `coupling-library '${ref}' declares \`${k}\` — a coupling library is nothing but roles + wiring (esm-spec §10.9)`,
      )
    }
  }
}

/** Check the required payload before inspecting any role references (§10.9). */
export function emptyCouplingLibraryPayload(
  roleCount: number,
  edgeCount: number,
  ref = '<root>',
): StructuralError | undefined {
  if (roleCount === 0) {
    return {
      path: '/coupling_roles',
      code: ERROR_CODES.COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
      message: `coupling-library '${ref}' declares no roles (esm-spec §10.9: \`coupling_roles\` is required, non-empty)`,
      details: {},
    }
  }
  if (edgeCount === 0) {
    return {
      path: '/coupling',
      code: ERROR_CODES.COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
      message: `coupling-library '${ref}' has an empty \`coupling\` array (esm-spec §10.9: required, non-empty)`,
      details: {},
    }
  }
  return undefined
}

/**
 * Validate a resolved coupling-library document and expand one `coupling_import`
 * entry into its concrete edges, bound to `bind`. Raises the esm-spec §10.11
 * diagnostics.
 */
function expandOne(
  lib: unknown,
  ref: string,
  bind: Record<string, string>,
  file: EsmFile,
): CouplingEntry[] {
  if (!isCouplingLibraryDoc(lib)) {
    throw new EsmMachineryError(
      ERROR_CODES.COUPLING_IMPORT_NOT_LIBRARY,
      `coupling_import ref '${ref}' lacks top-level \`coupling_roles\` — not a coupling-library file (esm-spec §10.9)`,
    )
  }
  const doc = lib as Record<string, unknown>

  rejectImpureCouplingLibrary(doc, ref)

  const roles = isObject(doc.coupling_roles) ? Object.keys(doc.coupling_roles) : []
  const edges = Array.isArray(doc.coupling) ? (doc.coupling as unknown[]) : []
  const payloadError = emptyCouplingLibraryPayload(roles.length, edges.length, ref)
  if (payloadError) throw new EsmMachineryError(payloadError.code, payloadError.message)

  // Edge-type + role-scope checks over the declared roles.
  const roleSet = new Set(roles)
  const usedRoles = new Set<string>()
  for (const edge of edges) {
    if (!isObject(edge)) continue
    const type = edge.type
    if (type === COUPLING_IMPORT_TYPE) {
      throw new EsmMachineryError(
        ERROR_CODES.COUPLING_LIBRARY_NESTED_IMPORT,
        `coupling-library '${ref}' contains a nested coupling_import (v1 forbids layering, esm-spec §10.9)`,
      )
    }
    if (type === 'callback' || 'operator_imports' in edge) {
      throw new EsmMachineryError(
        ERROR_CODES.COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
        `coupling-library '${ref}' edge of type '${String(type)}' is not role-substitutable (no callback entries or edge-level operator_imports, esm-spec §10.9)`,
      )
    }
    if (typeof type !== 'string' || !ROLE_BEARING_TYPES.has(type)) {
      throw new EsmMachineryError(
        ERROR_CODES.COUPLING_LIBRARY_ILLEGAL_PAYLOAD,
        `coupling-library '${ref}' contains an unsupported edge type '${String(type)}' (esm-spec §10.9)`,
      )
    }
    for (const seg of collectRoleSegments(edge)) {
      if (!roleSet.has(seg)) {
        throw new EsmMachineryError(
          ERROR_CODES.COUPLING_EDGE_UNKNOWN_ROLE,
          `coupling-library '${ref}': edge references '${seg}', which is not a declared role (esm-spec §10.9)`,
        )
      }
      usedRoles.add(seg)
    }
  }
  for (const role of roles) {
    if (!usedRoles.has(role)) {
      throw new EsmMachineryError(
        ERROR_CODES.COUPLING_ROLE_UNUSED,
        `coupling-library '${ref}': role '${role}' is declared but referenced by no edge (esm-spec §10.9)`,
      )
    }
  }

  // Binding — total and checked (esm-spec §10.10.1).
  for (const key of Object.keys(bind)) {
    if (!roleSet.has(key)) {
      throw new EsmMachineryError(
        ERROR_CODES.COUPLING_IMPORT_UNKNOWN_ROLE,
        `coupling_import ref '${ref}': bind key '${key}' is not a declared role (esm-spec §10.10.1)`,
      )
    }
  }
  for (const role of roles) {
    if (!(role in bind)) {
      throw new EsmMachineryError(
        ERROR_CODES.COUPLING_IMPORT_ROLE_UNBOUND,
        `coupling_import ref '${ref}': role '${role}' has no bind entry (binding is total, esm-spec §10.10.1)`,
      )
    }
    if (!resolvesToComponent(file, bind[role])) {
      throw new EsmMachineryError(
        ERROR_CODES.COUPLING_IMPORT_BIND_NOT_A_COMPONENT,
        `coupling_import ref '${ref}': bind '${role}' -> '${bind[role]}' does not resolve to a component (esm-spec §10.10.1)`,
      )
    }
  }

  // Expand: substitute bound actuals for role names, one simultaneous rewrite.
  // Only the sites {@link collectRoleSegments} counts are substituted, so a
  // dotless ref at a scoped-only site is left alone.
  const rw: RefFn = (r) => rewriteScopedRef(r, bind)
  const rwScoped: RefFn = (r) => (r.includes('.') ? rw(r) : r)
  const expanded: CouplingEntry[] = []
  for (const edge of edges) {
    const clone = deepClone(edge) as Record<string, unknown>
    rewriteEntryInPlace(clone, rw, rwScoped)
    expanded.push(clone as unknown as CouplingEntry)
  }
  return expanded
}

/**
 * The coupling entry `edge` with the definitions its transform references
 * expanded: those of the component of `file` that owns its `to` (esm-spec
 * §10.4). Load expands an authored entry's; a library edge has an owner only
 * once {@link expandCouplingImports} has bound it. `scope` names the transform in
 * a refusal.
 */
export function expandTransformReferences(
  edge: CouplingEntry,
  file: EsmFile,
  scope: string,
): CouplingEntry {
  if (edge.type !== 'variable_map' || !isObject(edge.transform) || typeof edge.to !== 'string') {
    return edge
  }
  const owner = edge.to.split('.', 1)[0]!
  const section = file.models && owner in file.models ? 'models' : 'reaction_systems'
  const operators = file.componentTemplates?.[`${section}.${owner}`] ?? {}
  const receiver = subsystemAt(
    (file[section]?.[owner] ?? {}) as Record<string, unknown>,
    writtenSubsystem(edge.to),
  )
  new CalledBodies(operators as Record<string, unknown>, `${section}.${owner}`).check(
    edge.transform,
    declaredNames(receiver),
    scope,
  )
  const bound = { [section]: { [owner]: { operators } }, coupling: [edge] }
  return expandDocument(bound).coupling[0]!
}

/**
 * Resolve a `bind` value as a component path (esm-spec §10.10.1) — a system
 * node, walking `models`/`reaction_systems` then nested `subsystems`, never
 * terminating on a variable. A data source is not a component from 1.0.0 and so
 * is not a bindable path.
 */
function resolvesToComponent(file: EsmFile, value: string): boolean {
  const segs = value.split('.')
  const top = segs[0]
  const f = file as unknown as Record<string, Record<string, unknown> | undefined>
  let node: unknown = f.models?.[top] ?? f.reaction_systems?.[top]
  if (!isObject(node)) return false
  for (let i = 1; i < segs.length; i++) {
    const subs = node.subsystems
    if (!isObject(subs)) return false
    node = subs[segs[i]]
    if (!isObject(node)) return false
  }
  return true
}

/**
 * Expand every `coupling_import` entry in `file.coupling` into concrete edges,
 * splicing them in the position of the import entry (esm-spec §10.10.3).
 * Returns the effective coupling array, or `undefined` if the file has no
 * `coupling` block. Non-import entries pass through untouched; a file with no
 * `coupling_import` entries needs no `options` and returns `file.coupling`
 * verbatim.
 */
export function expandCouplingImports(
  file: EsmFile,
  options: CouplingImportOptions = {},
): CouplingEntry[] | undefined {
  const coupling = file.coupling
  if (!coupling) return undefined
  if (
    !coupling.some((e) => isObject(e) && (e as { type?: unknown }).type === COUPLING_IMPORT_TYPE)
  ) {
    return coupling
  }
  const loadRef = options.loadRef ?? defaultLoadRef
  // A document loaded from a known location resolves its relative imports
  // against that location (esm-spec §10.10 -> §4.7); the option is the base for
  // a document that carries none (built in memory, or loaded without a base).
  const basePath = file.couplingImportBase ?? options.basePath ?? '.'
  const out: CouplingEntry[] = []
  for (const entry of coupling) {
    if ((entry as { type?: unknown }).type !== COUPLING_IMPORT_TYPE) {
      out.push(entry)
      continue
    }
    const imp = entry as CouplingImport
    // `ref`/`bind` are schema-constrained (`ref` a string, `bind` a string→
    // string map) and this runs post-schema-validation, so the fallbacks below
    // are DEFENSIVE only — a well-formed document never exercises them. They
    // are intentionally left as silent coercions rather than a new up-front
    // diagnostic so no pinned load-error code/message is disturbed; a malformed
    // `ref` ('') or dropped non-string bind surfaces as the existing
    // downstream `coupling_import_unresolved` / role-binding diagnostics.
    // esm-spec §10.10: a `coupling_import` ref "resolves by the §4.7 reference
    // formats (relative path, absolute path, URL, `${VAR}`)". Expand ONCE here,
    // where the ref leaves the document — ahead of `loadRef`, so the default
    // loader's remote classification and path join, and any caller-supplied
    // `loadRef` hook, all see the same expanded string the diagnostics name.
    const ref = expandRefEnv(typeof imp.ref === 'string' ? imp.ref : '')
    const bind: Record<string, string> = {}
    if (isObject(imp.bind)) {
      for (const [k, v] of Object.entries(imp.bind)) if (typeof v === 'string') bind[k] = v
    }
    let lib: unknown
    try {
      // esm-spec §4.7: a standard-library ref reads the bundled lib/, whatever
      // `loadRef` hook the caller supplied.
      const std = classifyStdRef(ref, basePath)
      lib =
        std !== undefined ? parseCouplingLibrary(ref, readStdRef(ref, std)) : loadRef(ref, basePath)
    } catch (e) {
      if (e instanceof EsmMachineryError) throw e
      // A removed operator keeps its own code (esm-spec §1.2.1, §4.2).
      if (e instanceof EsmDiagnosticError && e.code === ERROR_CODES.REMOVED_OP) throw e
      throw new EsmMachineryError(
        ERROR_CODES.COUPLING_IMPORT_UNRESOLVED,
        `coupling_import ref '${ref}' failed to load: ${e instanceof Error ? e.message : String(e)}`,
      )
    }
    for (const expandedEdge of expandOne(lib, ref, bind, file)) out.push(expandedEdge)
  }
  return out
}
