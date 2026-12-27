/**
 * Subsystem reference loading for the ESM format (esm-spec §4.7).
 *
 * Resolves subsystem `ref` fields by loading the referenced ESM file (local
 * path or remote URL), resolving any §9.7 template machinery + metaparameters
 * the referenced document carries against this edge's `bindings` / injected
 * imports, lowering it to the §9.6.3 fixpoint, then inlining the single
 * extracted component in place. Resolution is recursive with path-scoped
 * circular-reference detection.
 *
 * File access: local refs are read asynchronously via `node:fs/promises`
 * (dynamic import so the module still parses in a browser), remote refs via
 * `fetch`. Historically this module was purely fetch/fs I/O and so worked in
 * both Node and the browser; that is no longer unconditional. Once a ref
 * carries §9.7 machinery, resolution drives the SYNCHRONOUS §9.7 resolver over
 * the already-loaded content (`resolveTemplateMachinery`), which needs a
 * synchronous file reader for any transitive template-library imports — a
 * plain-fetch browser host cannot satisfy that, so a machinery-bearing ref is
 * fully resolvable only under Node (or a host supplying its own readFile hook).
 */

import { pointerToken } from './json-pointer.js'
import type { EsmFile, Model, ReactionSystem, SubsystemRef } from './types.js'
import {
  EsmMachineryError,
  collectApplyNames,
  deepEqual,
  expandLoadedDocument,
  scopedShapes,
  hoistMountedTemplates,
  MOUNTED_KEY,
  type SubsystemOwners,
  renameTransforms,
  indexSetDeclEqual,
  lowerExpressionTemplates,
  atLeastEmitVersion,
  materializeComponentBlock,
  receivedTransformRefs,
  rememberTransformSources,
  refClosure,
  rejectNegativeIndexSetSizes,
} from './lower-expression-templates.js'
import { ReceivedTransforms } from './received-transforms.js'
import { bareApplication, markBareApplication } from './template-origin.js'
import { deepClone } from './object-utils.js'
import { applyMountLiftOver, liftedModels, refuseSiblingReads } from './lift-over.js'
import {
  appendComponentImports,
  applyMountIndexSetRename,
  renameAdvice,
  renameExample,
  type NestedAxisEdge,
  applyScopeInjections,
  collectMountDeclaredMetaparameters,
  foldMountContribution,
  evalMetaExpr,
  isTemplateLibraryDoc,
  requireMetaExpr,
  resolveTemplateMachinery,
} from './template-imports.js'
import { isCouplingLibraryDoc } from './coupling-imports.js'
import { EnumLoweringError, lowerEnums, lowerMountedDocumentEnums } from './lower-enums.js'
import {
  canonicalizePath,
  decodeDocument,
  expandRefEnv,
  isRemoteRef,
  joinPath,
  normalizeRef,
  readFileSyncNode,
} from './path-utils.js'
import { STDLIB_BASE, classifyStdRef, readStdRef } from './stdlib.js'
import { ERROR_CODES, EsmDiagnosticError } from './errors.js'
import { applyMountUrlSubstitutions, resolveDataSourceUrls } from './data-source-urls.js'
import { loadString, rememberTemplateApplications, validateSchema, ROOT_PATH } from './parse.js'
import { toJson } from './serialize.js'
import {
  prepareDocumentOps,
  raiseFaqVersionFloor,
  raiseSpecialFunctionVersionFloor,
  rejectVersionGatedConstructs,
} from './parse.js'
import { omittedPrecision } from './precision.js'
import { raiseConstUnitsVersionFloor } from './solver.js'
import { raiseVariableBoundsVersionFloor } from './variable-bounds.js'
import { raisePlaceholderVersionFloor } from './placeholder-axes.js'
import { rejectDeclarationKeyFindings } from './validate/model-checks.js'

/**
 * Error thrown when a circular reference is detected during subsystem resolution.
 */
export class CircularReferenceError extends EsmDiagnosticError {
  /** The chain of references that form the cycle */
  public readonly chain: string[]

  constructor(chain: string[]) {
    super(ERROR_CODES.CIRCULAR_DEPENDENCY, `Circular reference detected: ${chain.join(' -> ')}`)
    this.name = 'CircularReferenceError'
    this.chain = chain
  }
}

/**
 * Error thrown when a referenced file cannot be loaded, parsed, or uniquely
 * resolved to one system.
 *
 * Carries the CANONICAL cross-binding diagnostic code (see `ERROR_CODES`):
 *
 *  - `unresolved_subsystem_ref` (default) — the file does not exist, or could
 *    not be read or parsed.
 *  - `ambiguous_subsystem_ref` — the file WAS read, and holds more than one
 *    top-level system; §4.7 requires exactly one.
 *
 * The resolver is the only layer that reads the referenced file, so it is the
 * only layer that can tell those two apart — the synchronous `validate()` does
 * no I/O and reports every unresolved `{ref}` as `unresolved_subsystem_ref`.
 */
export class RefLoadError extends EsmDiagnosticError {
  /** The reference path or URL that failed to load */
  public readonly ref: string
  /**
   * Canonical code: `unresolved_subsystem_ref` or `ambiguous_subsystem_ref`
   * (or, for a load that fails at a mounted leaf, that failure's own code).
   */
  declare readonly code: string
  /**
   * JSON Pointer of the SUBSYSTEM ENTRY that carries the bad ref (e.g.
   * `/models/ClimateModel/subsystems/Atm`) — not the document root. The corpus
   * pins these errors at the offending mount, and a caller handed `$` has to go
   * hunting for which of a dozen mounts failed.
   */
  public readonly path: string

  constructor(
    ref: string,
    cause?: Error,
    code: string = ERROR_CODES.UNRESOLVED_SUBSYSTEM_REF,
    message?: string,
    path: string = ROOT_PATH,
  ) {
    super(
      code,
      message ??
        (cause ? `Failed to load ref "${ref}": ${cause.message}` : `Failed to load ref "${ref}"`),
    )
    this.name = 'RefLoadError'
    this.ref = ref
    this.path = path
  }
}

/**
 * Enforce the §4.7 invariant that a referenced subsystem file holds EXACTLY ONE
 * top-level system.
 *
 * A file with two models (or a model plus a loader) gives the mount no way to
 * say WHICH one it means. The loader used to silently take the first entry —
 * `Object.entries(parsed.models)[0]` — so a multi-system file resolved to
 * whichever component happened to serialize first: a silent, order-dependent
 * mis-mount. It is instead a hard `ambiguous_subsystem_ref`, the code the shared
 * corpus pins for `subsystem_ref_ambiguous.esm`.
 */
function assertSingleTopLevelSystem(parsed: EsmFile, ref: string, path: string): void {
  // `data_sources` is NOT counted: from 1.0.0 a data source is not a component,
  // so a file carrying models plus an ingest registry still holds exactly one
  // top-level system (esm-spec 5.5).
  const systems = [
    ...Object.keys(parsed.models ?? {}),
    ...Object.keys(parsed.reaction_systems ?? {}),
  ]
  if (systems.length > 1) {
    throw new RefLoadError(
      ref,
      undefined,
      ERROR_CODES.AMBIGUOUS_SUBSYSTEM_REF,
      `Subsystem reference '${ref}' resolves to a file containing multiple top-level systems; ` +
        `exactly one is required (found ${systems.join(', ')})`,
      path,
    )
  }
}

/**
 * Resolve all subsystem references in an ESM file by loading and inlining
 * the referenced content.
 *
 * For each subsystem with a `ref` field:
 * - If the ref starts with `http://` or `https://`, fetch from the URL
 * - Otherwise, resolve as a local file path relative to basePath and read with fs
 *
 * The function mutates the input file in place, replacing ref-only subsystems
 * with the resolved content. Resolution is recursive: if a loaded subsystem
 * itself contains refs, those are resolved too.
 *
 * @param file - The ESM file to resolve (mutated in place)
 * @param basePath - Base directory for resolving relative file paths
 * @param read - Synchronous reader for a referenced document's bytes
 * @param loaderMetaparameters - The loader-API metaparameter bindings the
 *   document was loaded with (esm-spec §9.7.6 binding site 4), which BACKFILL
 *   each mount edge's close for the names the leaf declares (§4.7 "Two mount
 *   forms, one mechanism"). Defaults to the `loaderMetaparameters` sidecar
 *   `load*` attached, so a document loaded with `metaparameters` carries them
 *   here without the caller restating them.
 * @throws CircularReferenceError if a circular reference chain is detected
 * @throws RefLoadError if a referenced file cannot be loaded or parsed
 */
export function resolveSubsystemRefsSync(
  file: EsmFile,
  basePath: string,
  read: SyncRefReader = loadRefSync,
  loaderMetaparameters?: Readonly<Record<string, number>>,
): void {
  const resolving = new Set<string>()
  // esm-spec §4.7 "Two mount forms, one mechanism": the loader-API bindings
  // reach THIS mount form too, so a leaf mounted as a subsystem gets the same
  // site-4 backfill a top-level-mounted leaf gets and a discovered `extent`
  // sizes its axis at either attachment point. In this binding `load` does not
  // inline `{ref}` mounts, so the bindings arrive via the non-enumerable
  // sidecar `load*` attaches (see `EsmFile.loaderMetaparameters`) unless a
  // direct caller passes them.
  const apiMeta: Readonly<Record<string, number>> =
    loaderMetaparameters ??
    (file as { loaderMetaparameters?: Record<string, number> }).loaderMetaparameters ??
    {}
  // The root's edges carry no forwarded bindings: nothing sits above the root.
  const meta: MountMeta = {
    api: apiMeta,
    forwarded: {},
    received: (name) => ReceivedTransforms.of(file.coupling, name),
  }
  // The ROOT document's closed metaparameter environment, attached by `load*`
  // on the same non-enumerable sidecar `loaderMetaparameters` uses. Each §4.7
  // contribution folds against it as it merges (esm-spec §4.7 "Index-set
  // merge"); by the time this entry point runs, the `metaparameters` block it
  // was computed from has been consumed by resolution.
  const rootEnv: Readonly<Record<string, number>> =
    (file as { rootMetaEnv?: Record<string, number> }).rootMetaEnv ?? {}

  // The importing document's index-set registry (esm-spec §4.7): every
  // referenced subsystem file's top-level `index_sets` merge into it, threaded
  // down the model walk (mirrors §9.7.5). When the document already declares
  // `index_sets`, the registry ALIASES that same object so merges accumulate in
  // place; otherwise it starts as a detached `{}` that is only attached back
  // below if a merge actually contributed axes (so an index-set-less, mount-less
  // document keeps no empty `index_sets` block).
  const registry: AxisRegistry = {
    sets: (file.index_sets as Record<string, unknown> | undefined) ?? {},
    origins: new Map(),
  }
  // A lift names this document's own axes, independent of the order sibling
  // mounts contribute axes to the mutable merge registry.
  const hostIndexSets = { ...file.index_sets }
  const lifted = liftedTopLevelNames(file)
  const bareReaders = liftedModels(file.models)

  // Which ROOT components mount a `subsystems.<k>` `{ ref }`, or are a top-level
  // `{ ref }` mount themselves, recorded BEFORE the walk below inlines them —
  // afterwards the stubs are gone. Only these are re-lowered at the end (see
  // `relowerThroughInlinedMounts`).
  const mountingComponents = componentsWithSubsystemRefs(file)

  // esm-spec §4.7 "Working precision crosses a mount": the root's effective
  // precision, which every edge it carries compares its leaf against.
  const precision = declaredElementType(file) ?? omittedPrecision(file.esm)

  // Process all models. A top-level `models.<k>` that is a bare `{ ref }` is a
  // MOUNT EDGE in its own right (esm-spec §4.7 "Two mount forms, one
  // mechanism"), not a component with subsystems to walk, so it is inlined
  // here; everything else recurses into its `subsystems`.
  if (file.models) {
    for (const [name, model] of Object.entries(file.models)) {
      const pointer = `/models/${pointerToken(name)}`
      if (isTopLevelMountEdge(model)) {
        inlineTopLevelRef(
          MODEL_MOUNT,
          file,
          name,
          model,
          basePath,
          resolving,
          registry,
          read,
          pointer,
          meta,
          rootEnv,
          [],
          precision,
          hostIndexSets,
          lifted,
        )
      } else {
        resolveModelRefs(
          model,
          basePath,
          resolving,
          [name],
          registry,
          read,
          pointer,
          belowComponent(meta, name),
          rootEnv,
          precision,
          hostIndexSets,
          lifted,
        )
      }
    }
  }

  // Process all reaction systems. Per esm-spec §4.7 the index-set merge is a
  // model-mount mechanism at the `subsystems.<k>` form; reaction-system
  // subsystem refs do not merge index sets (mirrors the Julia reference, which
  // threads the registry only into the model walk). A top-level
  // `reaction_systems.<k>` mount does merge, as a top-level `models.<k>` mount
  // does ("Two mount forms, one mechanism").
  if (file.reaction_systems) {
    for (const [name, rs] of Object.entries(file.reaction_systems)) {
      // esm-spec §4.7 "Two mount forms, one mechanism": a top-level
      // `reaction_systems.<k>` entry that is a bare `{ ref }` — a `ref` string
      // and no `species` — is a mount edge at the other top-level attachment
      // point, inlined through the same pipeline as a `models.<k>` edge.
      if (isTopLevelReactionSystemMountEdge(rs)) {
        inlineTopLevelRef(
          REACTION_SYSTEM_MOUNT,
          file,
          name,
          rs,
          basePath,
          resolving,
          registry,
          read,
          `/reaction_systems/${pointerToken(name)}`,
          meta,
          rootEnv,
          [],
          precision,
          hostIndexSets,
          lifted,
        )
        continue
      }
      resolveReactionSystemRefs(
        rs,
        basePath,
        resolving,
        [name],
        read,
        `/reaction_systems/${pointerToken(name)}`,
        belowComponent(meta, name),
        rootEnv,
        precision,
        hostIndexSets,
        lifted,
      )
    }
  }

  refuseSiblingReads(file.models, bareReaders)

  // Attach the registry only if the merge actually contributed axes to a
  // previously index-set-less document (no empty `index_sets: {}` otherwise).
  if (!file.index_sets && Object.keys(registry.sets).length > 0) {
    ;(file as { index_sets?: unknown }).index_sets = registry.sets
  }

  // esm-spec §4.7 "A mounted document's data sources": every mount above, of
  // either form, carried its leaf's resolved sources up on the component it
  // spliced in; they join the root's registry here.
  hoistMountedDataSources(file)

  // esm-spec §9.7.10 / issue #311: re-run the §9.6.3 rewrite pass over each
  // root component that just had mounted content spliced into it.
  relowerThroughInlinedMounts(file, mountingComponents)

  // A mounted child may have brought `faq` into a parent that never spells it.
  // The parent's authored bytes are legal at 1.0.0, but the RESOLVED document
  // carries the node, and `validate()` re-enters the loader with exactly this
  // object — so without the floor the §2.2.4 gate fires on a document nobody
  // mis-authored. Same stamp `toJson` applies on the way out.
  raiseFaqVersionFloor(file)
  // Likewise a mounted esm 1.2.0 leaf's unit-bearing `const` (esm-spec §4.8.5).
  raiseConstUnitsVersionFloor(file)
  // Likewise a mounted esm 2.1.0 leaf's variable bounds, or a 2.7.0 leaf's
  // expression bounds (esm-spec §6.3.2).
  raiseVariableBoundsVersionFloor(file)
  // Likewise a mounted esm 2.6.0 leaf's special functions (esm-spec §4.2).
  raiseSpecialFunctionVersionFloor(file)
  // Likewise a mounted esm 2.8.0 leaf's `placeholder` (esm-spec §6.4).
  raisePlaceholderVersionFloor(file)
}

/**
 * Async resolution — the only entry point that can reach a REMOTE
 * (`http(s)://`) ref, since `fetch` cannot be awaited synchronously.
 *
 * It is a thin shell around the SYNC core: fetch every reachable ref into a
 * cache first, then run the one and only resolution walk against that cache.
 * There is deliberately no second walk implementing the same semantics — index-set
 * merging, the §4.7 single-component invariant, template-machinery lowering,
 * cycle detection and component inlining exist in exactly one place, so the sync
 * and async paths cannot drift apart.
 */
export async function resolveSubsystemRefs(
  file: EsmFile,
  basePath: string,
  loaderMetaparameters?: Readonly<Record<string, number>>,
): Promise<void> {
  const cache = new Map<string, string>()
  await prefetchRefs(file, basePath, cache, new Set())
  resolveSubsystemRefsSync(
    file,
    basePath,
    (ref, refBase) => {
      const cached = cache.get(normalizeRef(ref, refBase))
      // Unreachable in practice (the prefetch walks the same `ref` fields), but
      // fail CLOSED rather than silently leaving a stub unresolved.
      if (cached === undefined) throw new RefLoadError(ref)
      return cached
    },
    loaderMetaparameters,
  )
}

/**
 * Walk the `subsystems[*].ref` graph over RAW JSON and read every reachable
 * document into `cache`, so the sync core can then run without doing I/O itself.
 *
 * Raw JSON is the right surface to scan: a `ref` is a structural field, and
 * neither scope injection nor template lowering can introduce or remove one — so
 * the set of reachable refs is identical before and after the machinery runs.
 * `seen` both dedupes shared mounts and stops the prefetch from looping on a
 * CYCLE; the cycle itself is still detected and reported by the sync core, which
 * owns that rule.
 */
async function prefetchRefs(
  doc: unknown,
  basePath: string,
  cache: Map<string, string>,
  seen: Set<string>,
): Promise<void> {
  // `isEdge` is the SAME classifier the sync core applies to the map being
  // walked, so an entry is fetched here exactly when the sync pass will treat it
  // as a mount edge, and walked as a component exactly when the sync pass will
  // walk its `subsystems`. A mismatch either fetches a ref nothing reads or
  // leaves a nested ref the sync pass needs out of the cache.
  const walk = async (
    subsystems: unknown,
    currentBase: string,
    isEdge: (entry: unknown) => boolean = isSubsystemMountEdge,
  ): Promise<void> => {
    if (typeof subsystems !== 'object' || subsystems === null) return
    for (const sub of Object.values(subsystems as Record<string, unknown>)) {
      if (!isEdge(sub)) {
        walkComponent(sub, currentBase)
        await walkNested(sub, currentBase)
        continue
      }
      const authoredRef = (sub as RefEdge).ref as string
      // esm-spec §4.7 `${VAR}` expansion, ONCE, where the ref leaves the
      // document — ahead of the `isRemoteRef` classification below and ahead of
      // the cache key. The sync core expands at its own read of `sub.ref` with
      // the identical helper, so the key it looks up is the key stored here.
      const ref = expandRefEnv(authoredRef)
      const key = normalizeRef(ref, currentBase)
      if (seen.has(key)) continue
      seen.add(key)

      let content: string
      try {
        content = await loadRef(ref, currentBase)
      } catch {
        // An unreadable target (missing file / failed fetch) is the sync core's
        // error to report — resolveRefEdge re-throws it WITH the offending
        // mount's JSON Pointer attached (the async prefetch has no pointer
        // context). Leave it uncached and let the sync pass reject it. Mirrors
        // the malformed-JSON handling below.
        continue
      }
      cache.set(key, content)

      const refBase = refBaseOf(ref, currentBase)
      let parsed: unknown
      try {
        // esm-spec §1.2.1: the format is the target's extension.
        parsed = decodeDocument(content, key)
      } catch {
        // A malformed target is the sync core's error to report, with its code.
        continue
      }
      // A referenced document is a document: same wire boundary as the root
      // (docs/content/rfcs/faq-node-rename.md §5.2). OUTSIDE the try above, so
      // a `removed_op` is raised rather than silently skipping the target.
      // Silent: this pre-fetch copy is discarded, and the sync core's own read
      // of the same target warns `deprecated_op` once.
      prepareDocumentOps(parsed, { warn: false })
      await walkDocument(parsed, refBase)
    }
  }

  const walkNested = async (component: unknown, base: string): Promise<void> => {
    const nested = (component as { subsystems?: unknown } | null)?.subsystems
    if (nested) await walk(nested, base)
  }
  // Kept as a no-op hook so the recursion reads symmetrically; components carry
  // no refs outside `subsystems`.
  const walkComponent = (_component: unknown, _base: string): void => {}

  const walkDocument = async (parsed: unknown, base: string): Promise<void> => {
    const root = parsed as { models?: object; reaction_systems?: object } | null
    // The two top-level attachment points (esm-spec §4.7 "Two mount forms, one
    // mechanism") are walked like a `subsystems` map — a mount edge is fetched
    // and recursed into, a component has its own `subsystems` walked — but each
    // tells an edge from a component with its own top-level discriminator.
    await walk(root?.models ?? {}, base, (m) => isTopLevelMountEdge(m as Model | SubsystemRef))
    await walk(root?.reaction_systems ?? {}, base, isTopLevelReactionSystemMountEdge)
  }

  await walkDocument(doc, basePath)
}

/**
 * One-line rendering of an index-set declaration — `kind=interval, size=59` —
 * so the §4.7 collision diagnostic names both definitions rather than only the
 * axis they disagree about. Mirrors the Julia / Python `_index_set_show`.
 */
function showIndexSet(decl: unknown): string {
  if (typeof decl !== 'object' || decl === null || Array.isArray(decl)) return JSON.stringify(decl)
  const d = decl as Record<string, unknown>
  const parts: string[] = []
  for (const k of ['kind', 'size', 'members', 'of', 'from_faq']) {
    if (d[k] !== undefined && d[k] !== null) parts.push(`${k}=${JSON.stringify(d[k])}`)
  }
  if (d.records === true) parts.push('records=true')
  return parts.length > 0 ? parts.join(', ') : JSON.stringify(decl)
}

/**
 * Which of a document's own mounts brought it an axis: the mount's `ref`, and
 * `key`, the axis's name in the mounted document before the edge's
 * `index_set_rename`. `nested` is the edge to rename the axis at when it
 * reached the mounted document through a mount nested inside that one.
 */
interface AxisOrigin {
  ref: string
  key: string
  nested: NestedAxisEdge[] | undefined
}

/**
 * A document's index-set registry while its mounts merge into it, with the
 * origin of each axis a mount added.
 */
interface AxisRegistry {
  sets: Record<string, unknown>
  origins: Map<string, AxisOrigin[]>
}

/**
 * Merge a referenced subsystem file's top-level `index_sets` into the importing
 * document's registry (esm-spec §4.7, mirroring the §9.7.5 template-import
 * merge). The referenced document's metaparameters are already closed and
 * folded, so the merge compares concrete declarations. Deep-equal redeclaration
 * is idempotent; a non-equal collision throws `subsystem_index_set_conflict`
 * (§9.6.6) — the mounted-mesh failure mode this makes loud: a mesh file whose
 * axis size disagrees with the importer's declaration must fail at load, not
 * silently resolve against the importer.
 */
function mergeSubsystemIndexSets(
  registry: AxisRegistry,
  mounted: MountedDocument,
  edge: RefEdge,
  ref: string,
  rootEnv: Record<string, number> = {},
): void {
  const loadedIsets = (mounted.doc as { index_sets?: unknown }).index_sets
  if (!isPlainObject(loadedIsets)) return
  const authored = new Map(
    Object.entries((edge.index_set_rename ?? {}) as Record<string, string>).map(([from, to]) => [
      to,
      from,
    ]),
  )
  for (const [n, raw] of Object.entries(loadedIsets)) {
    const origin: AxisOrigin = {
      ref,
      key: authored.get(n) ?? n,
      nested: mounted.nestedAxes.get(n),
    }
    if (mergeIndexSet(registry.sets, n, raw, origin, rootEnv)) {
      registry.origins.set(n, [origin])
    } else {
      registry.origins.get(n)?.push(origin)
    }
  }
}

/** Merge one mounted index set into `sets`, and say whether it was new there. */
function mergeIndexSet(
  sets: Record<string, unknown>,
  n: string,
  raw: unknown,
  origin: AxisOrigin,
  env: Readonly<Record<string, number>>,
): boolean {
  // esm-spec §4.7 "Index-set merge": a §4.7 mount resolves POST-CLOSE, so the
  // registry side has already folded to integers. Fold the incoming
  // contribution against the MOUNTING document's closed environment before
  // comparing, or two identical declarations collide (issue #198) and a
  // contribution the leaf could not size is published still symbolic.
  const decl = foldMountContribution(raw, env)
  rejectNegativeIndexSetSizes({ [n]: decl })
  if (!Object.prototype.hasOwnProperty.call(sets, n)) {
    sets[n] = decl
    return true
  }
  if (indexSetDeclEqual(sets[n], decl)) return false
  const { ref, key, nested } = origin
  const advice = nested
    ? `. ${renameAdvice(nested, n, `${n}_2`)}`
    : `, e.g. ${renameExample(ref, key, `${n}_2`)}.`
  throw new EsmMachineryError(
    ERROR_CODES.SUBSYSTEM_INDEX_SET_CONFLICT,
    `index set '${n}' from subsystem ref '${ref}' (${showIndexSet(decl)}) collides with a non-deep-equal declaration already in the importing document's registry (${showIndexSet(sets[n])}) — contributed by the document's own \`index_sets\` or by an earlier mount. A referenced subsystem file's top-level index_sets merge into the importing document's registry; deep-equal redeclaration is idempotent, a size/kind disagreement is a load-time error (esm-spec §4.7). If the two are genuinely different axes that happen to share a name, rename one at its mount edge with \`index_set_rename\` (esm-spec §4.7 "Mount-edge index-set renaming")${advice}`,
  )
}

/**
 * Read the optional metaparameter `bindings` off a `{ ref, bindings }`
 * subsystem entry (esm-spec §9.7.6 binding site 3), folding each value to a
 * concrete integer at the mount.
 *
 * A value may be a *metaparameter expression* — an integer literal, a name in
 * the MOUNTING document's metaparameter scope, or a `{op: +|-|*|/, args}` tree
 * over the same (e.g. `NTGT = NX*NY`). Unlike an import edge, a §4.7 subsystem
 * ref is resolved as a complete document folded to concrete integers at the
 * mount, so its binding values cannot be carried symbolically: each folds
 * IMMEDIATELY against the mounting document's already-closed metaparameter
 * environment. That closing has already happened — `load` → `resolveTemplate
 * Machinery` substitutes the mounting doc's closed metaparameters into these
 * ref bindings before this runs (a symbolic `NX*NY` arrives here as `18*20`),
 * so the fold below closes against an empty env; a free name that survived the
 * substitution is a genuine mount-edge typo and folds to
 * `operator_import_unknown_name`, reported at the edge.
 */
function readEdgeBindings(sub: { bindings?: unknown }, scope: string): Record<string, number> {
  const out: Record<string, number> = {}
  const raw = sub.bindings
  if (raw === undefined || raw === null) return out
  if (typeof raw !== 'object' || Array.isArray(raw)) {
    throw new EsmMachineryError(
      ERROR_CODES.METAPARAMETER_TYPE_ERROR,
      `${scope}: \`bindings\` must be an object (esm-spec §9.7.6)`,
    )
  }
  for (const [k, v] of Object.entries(raw as Record<string, unknown>)) {
    const expr = requireMetaExpr(v, `${scope}: binding '${k}'`)
    out[k] = evalMetaExpr(expr, {}, `mount ${scope}, binding '${k}'`)
  }
  return out
}

/**
 * The §9.7.6 site-4 BACKFILL for one §4.7 mount edge: the load's loader-API
 * bindings, restricted to the metaparameter names the mounted LEAF declares.
 *
 * Both halves matter. Restricting to the leaf's declarations is what keeps an
 * assembler's unrelated metaparameter from silently resizing a leaf axis the
 * edge never bound — and keeps a leaf that declares nothing from being handed a
 * name it would refuse as `operator_import_unknown_name`. Reading the loader-API
 * map ALONE — never the mounting document's own declared defaults — is the other
 * half: a default is the assembler's value for the assembler's scope, and §4.7
 * gives the edge `bindings` field for deliberately forwarding one.
 */
function backfillLeafBindings(
  leaf: EsmFile,
  apiMeta: Readonly<Record<string, number>>,
): Record<string, number> {
  const out: Record<string, number> = {}
  const declared = (leaf as { metaparameters?: Record<string, unknown> }).metaparameters
  if (declared === undefined || declared === null) return out
  for (const name of Object.keys(declared)) {
    const v = apiMeta[name]
    if (v !== undefined) out[name] = v
  }
  return out
}

/**
 * Read the optional `operator_imports` off a `{ ref, ... }`
 * subsystem edge (esm-spec §9.7.10 form A): raw §9.7.2 import entries injected
 * into the REFERENCED component's own template scope so a mounted
 * discretization-agnostic PDE leaf is lowered under the assembler-chosen
 * discretization. Returns `[]` when absent.
 *
 * The entries are written by the MOUNTING document, so a relative `ref` in one
 * resolves against that document's directory, `mountingBase` (esm-spec §4.7: a
 * relative path is "resolved relative to the directory of the referencing
 * file"), never against the leaf's directory the entries are resolved in once
 * injected. Each relative `ref` is therefore anchored here, on a copy of the
 * entry; the caller's document is not changed.
 */
function readEdgeInjectedImports(
  sub: { operator_imports?: unknown },
  mountingBase: string,
): unknown[] {
  const raw = sub.operator_imports
  if (raw === undefined || raw === null) return []
  if (!Array.isArray(raw)) {
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_NOT_LIBRARY,
      'subsystem-ref `operator_imports` must be a list of §9.7.2 import entries (esm-spec §9.7.10)',
    )
  }
  return raw.map((entry) => anchorInjectedImport(entry, mountingBase))
}

/**
 * `entry` with its relative `ref` anchored at `mountingBase`: joined onto it
 * (by URL joining for a URL-loaded document, as a sibling bundled file inside
 * the standard library), and made absolute against the working directory when
 * the base is itself relative, so the leaf's directory cannot re-anchor it.
 * `${VAR}` tokens are expanded first, as every ref read does (esm-spec §4.7),
 * so an expanded absolute path is not mistaken for a relative one. An entry
 * whose `ref` is absolute, a URL or a standard-library ref is returned as is.
 */
function anchorInjectedImport(entry: unknown, mountingBase: string): unknown {
  if (typeof entry !== 'object' || entry === null || Array.isArray(entry)) return entry
  const authored = (entry as { ref?: unknown }).ref
  if (typeof authored !== 'string' || authored.length === 0) return entry
  const ref = expandRefEnv(authored)
  if (ref.startsWith('/') || ref.startsWith('esm:') || isRemoteRef(ref)) return entry
  let anchored = normalizeRef(ref, mountingBase)
  if (!anchored.startsWith('/') && !anchored.startsWith('esm:') && !isRemoteRef(anchored)) {
    const cwd =
      typeof process !== 'undefined' && typeof process.cwd === 'function'
        ? process.cwd().replace(/\\/g, '/')
        : undefined
    if (cwd !== undefined) anchored = canonicalizePath(joinPath(cwd, anchored))
  }
  return { ...(entry as Record<string, unknown>), ref: anchored }
}

/**
 * The lowered leaf `doc` with each top-level component's `operators`
 * block kept for the mounting document (esm-spec §9.6.4 rule 1): the
 * match-less entries (the `match` rules have fired in the leaf) that a
 * reference reaches, one of the component's own or one in a coupling transform
 * it receives (§10.4). Mutates and returns `doc`. Mirrors the Julia reference
 * `_mounted_registries!`.
 */
function mountedRegistries(
  doc: Record<string, unknown>,
  received: ReceivedTransforms,
): Record<string, unknown> {
  for (const section of ['models', 'reaction_systems'] as const) {
    const comps = doc[section]
    if (!isPlainObject(comps)) continue
    for (const comp of Object.values(comps)) {
      if (!isPlainObject(comp)) continue
      const blk = comp.operators
      if (!isPlainObject(blk)) continue
      const names = received.asked(blk)
      for (const [k, v] of Object.entries(comp)) if (k !== 'operators') collectApplyNames(v, names)
      const reached = refClosure(names, blk)
      const keep = Object.fromEntries(Object.entries(blk).filter(([n]) => reached.has(n)))
      if (Object.keys(keep).length === 0) delete comp.operators
      else Object.assign(comp, { operators: keep, [MOUNTED_KEY]: true })
    }
  }
  return doc
}

/** What {@link applyMountLiftOver} takes after the component and its edge. */
type LiftArguments =
  Parameters<typeof applyMountLiftOver> extends [unknown, unknown, ...infer Rest] ? Rest : never

/**
 * {@link applyMountLiftOver} on a mounted component. The lift expands the
 * component's own references; it keeps the definitions a coupling transform it
 * receives still reads (esm-spec §10.4).
 */
function liftMounted(
  component: unknown,
  received: ReceivedTransforms,
  edge: { lift_over?: unknown },
  ...lift: LiftArguments
): void {
  const operators = isPlainObject(component) ? component.operators : undefined
  applyMountLiftOver(component, edge, ...lift)
  if (!Object.hasOwn(edge, 'lift_over') || operators === undefined) return
  ;(component as Record<string, unknown>).operators = operators
  mountedRegistries({ models: { mounted: component } }, received)
}

/** A plain JSON object (not an array, not null). */
function isPlainObject(v: unknown): v is Record<string, unknown> {
  return v !== null && typeof v === 'object' && !Array.isArray(v)
}

/** Is `decl` a `match` rule? */
function carriesMatch(decl: unknown): boolean {
  return isPlainObject(decl) && decl.match !== undefined && decl.match !== null
}

/**
 * A referenced document resolved at its mount edge, with the index sets that
 * only a mount nested inside it contributed.
 */
interface MountedDocument {
  doc: EsmFile
  nestedAxes: ReadonlyMap<string, NestedAxisEdge[]>
}

/**
 * Post-parse handling shared by model / reaction-system ref resolution:
 *
 * 1. A §4.7 subsystem ref MUST NOT target a template-library file — the two
 *    reference mechanisms are disjoint (`subsystem_ref_is_operator_library`,
 *    esm-spec §9.7.1).
 * 2. The referenced document's §9.7 machinery (template imports and
 *    metaparameters) is resolved in the referenced file's own directory,
 *    closed with this edge's `bindings` (esm-spec §9.7.6 binding site 3),
 *    and lowered to the §9.6.3 fixpoint before the single component is
 *    extracted and inlined.
 * 3. The edge's `injectedImports` (esm-spec §9.7.10 form A) are folded into
 *    the referenced component's own scope BEFORE resolution, so its
 *    rewrite-targets lower under the assembler-chosen discretization at the
 *    mount (the injection is consumed by the fixpoint and does not survive
 *    parse → emit).
 * 4. The load's loader-API bindings (`meta.api`, esm-spec §9.7.6 binding site
 *    4) and the bindings forwarded from an enclosing edge (`meta.forwarded`,
 *    §4.7 "Bindings reach through an assembly") BACKFILL this edge's close for
 *    the names the LEAF declares — §4.7 "Two mount forms, one mechanism". An
 *    explicit edge `binding` always wins.
 *
 * `file` is the referenced document's own location, for diagnostics.
 */
function resolveRefDocument(
  parsed: EsmFile,
  ref: string,
  file: string,
  refBasePath: string,
  bindings: Record<string, number>,
  injectedImports: readonly unknown[] = [],
  indexSetRename: unknown = undefined,
  meta: MountMeta = NO_MOUNT_META,
  mountForm: MountForm = 'subsystem',
  resolveNestedMounts?: (
    leaf: EsmFile,
    leafRegistry: AxisRegistry,
    leafEnv: Readonly<Record<string, number>>,
    leafMeta: MountMeta,
  ) => void,
  enclosingEnv: Readonly<Record<string, number>> = {},
  read: SyncRefReader = loadRefSync,
  received: ReceivedTransforms = ReceivedTransforms.NONE,
  selector?: string,
): MountedDocument {
  const mountLabel =
    mountForm === 'subsystem'
      ? `Subsystem ref '${ref}'`
      : `${mountForm.charAt(0).toUpperCase()}${mountForm.slice(1)} ref '${ref}'`
  if (isTemplateLibraryDoc(parsed)) {
    throw new EsmMachineryError(
      ERROR_CODES.SUBSYSTEM_REF_IS_OPERATOR_LIBRARY,
      `${mountLabel} targets a template-library file; libraries are imported via operator_imports (esm-spec §9.7.1)`,
    )
  }
  if (isCouplingLibraryDoc(parsed)) {
    throw new EsmMachineryError(
      ERROR_CODES.SUBSYSTEM_REF_IS_COUPLING_LIBRARY,
      `${mountLabel} targets a coupling-library file; libraries are imported via a coupling_import coupling entry (esm-spec §10.9)`,
    )
  }
  // esm-spec §4.7: the leaf is held to its OWN declared `esm` (as raised by the
  // `faq` normalization its caller already ran), by the same gates as the root.
  rejectVersionGatedConstructs(parsed)
  // esm-spec §4.7: a `{ ref }` resolves "before validation or any other
  // processing", so the referenced document's OWN nested mounts are inlined
  // HERE, ahead of the §9.7.10 injection and the §9.6.3 fixpoint below.
  // §9.7.10 defines the injection as "as if the target had added those entries
  // to the END of its own `operator_imports`", and a component's own
  // imports lower a rewrite-target inside a component it mounts — so the
  // fixpoint has to see the mounted content or the two halves of that sentence
  // disagree (issue #311).
  //
  // The contributions those mounts bring are STAGED in a leaf-local registry,
  // not merged: THIS leaf has not closed yet — `resolveTemplateMachinery` is
  // still below — and a §4.7 contribution must not join a registry before the
  // mounting document's §9.7.6 close. `foldNestedIndexSets` lands them after
  // it. Merging here would put the contribution back before the close, which is
  // exactly what the merge-order fix removed.
  const leafRegistry: AxisRegistry = { sets: {}, origins: new Map() }
  // esm-spec §4.7 "Two mount forms, one mechanism": the loader-API bindings
  // (§9.7.6 site 4) backfill this edge's close for the names the LEAF declares,
  // and an explicit edge binding wins over them. Computed HERE, before the
  // nested walk, because the fold environment below is built from it.
  // A binding forwarded from above (§4.7 "Bindings reach through an assembly")
  // backfills exactly as a loader-API one does, and an edge binding beats both.
  const effectiveBindings = {
    ...backfillLeafBindings(parsed, { ...meta.api, ...meta.forwarded }),
    ...bindings,
  }
  // The fold environment for everything this leaf's OWN mounts contribute:
  // the ENCLOSING environment overlaid with this leaf's CLOSED one, for the names
  // the leaf declares (esm-spec §4.7 "Which environment a contribution folds
  // against"). See `childFoldEnv`.
  const leafEnv = childFoldEnv(enclosingEnv, leafClosedEnv(parsed, effectiveBindings))
  // esm-spec §4.7 "Bindings reach through an assembly": what this leaf hands
  // its own mount edges. See `forwardThroughLeaf`.
  const forwarding = forwardThroughLeaf(parsed, refBasePath, bindings, meta, read)
  const { mountDeclared } = forwarding
  // esm-spec §10.4: the component this edge mounts resolves the coupling
  // transforms it receives, so the leaf's own mounts see them as that
  // component's.
  const mountedName = selector ?? soleComponentName(parsed)
  const leafMeta: MountMeta = {
    ...forwarding.leafMeta,
    received: (name) => (name === mountedName ? received : ReceivedTransforms.NONE),
  }
  if (resolveNestedMounts) resolveNestedMounts(parsed, leafRegistry, leafEnv, leafMeta)
  // esm-spec §9.7.10 form A: fold the subsystem-ref edge's injected imports
  // into the referenced component's scope before resolution — and, because the
  // nested mounts are already inlined above, the rewrite-targets of the
  // components the leaf itself mounts lower with it.
  const injectedRoot = applyScopeInjections(parsed, injectedImports)
  const machineryInput = (injectedRoot ?? parsed) as EsmFile
  // esm-spec §4.7 "Two mount forms, one mechanism": the loader-API bindings
  // (§9.7.6 site 4) seed this edge's close for the names the LEAF declares,
  // exactly as at a top-level `models.<k>` mount. Without it a discovered
  // `extent` (§8.9.4) reached a top-level-mounted leaf and not a
  // subsystem-mounted one, so the same two documents sized the same axis
  // differently depending only on which attachment point the assembler picked.
  //
  // FILTERED to the leaf's own declarations, and to the loader-API map ALONE:
  // forwarding the mounting document's declared defaults instead would let an
  // assembler's unrelated metaparameter silently resize a leaf axis this edge
  // never bound. An explicit edge `binding` overrides the backfill.
  // `resolveTemplateMachinery` returns null when the document carries no
  // §9.7 machinery (and rejects non-empty bindings against such a document
  // with `operator_import_unknown_name`).
  //
  // `mountedLeaf: true` — this IS a §4.7 mount edge. The leaf resolves in its
  // own scope, but its `index_sets` then merge into the MOUNTING document's
  // registry and close there, so an axis sized by a name only the assembler
  // declares stays symbolic rather than failing here (§9.7.6 site 5).
  // `mountDeclared` covers the leaf's OWN nested mounts, so the widening
  // composes down the reference DAG. It was read on the AUTHORED leaf, before
  // the nested walk inlined (and so erased) those mounts, and only when this
  // edge binds a name the leaf does not declare — the one case the site-4
  // check can need it for (a backfilled name is a declared one).
  const resolved = resolveTemplateMachinery(machineryInput, refBasePath, {
    metaparameters: effectiveBindings,
    validateSchema,
    mountDeclared,
    mountedLeaf: true,
  })
  // esm-spec §9.6.4 rule 1: the leaf is lowered in its own file and keeps its
  // references — no expansion at the mount edge. Each of its components keeps
  // its match-less template definitions (its `match` rules have fired here),
  // which the mounting document merges into its own registry
  // (`hoistMountedTemplates`, during the mounting component's lowering or in
  // `relowerThroughInlinedMounts`). An `enum` op in a body or a binding still
  // resolves against the leaf's own `enums` block below (esm-spec §9.3).
  const expanded = mountedRegistries(
    received.lowerLeaf(resolved ?? machineryInput, mountedName) as unknown as Record<
      string,
      unknown
    >,
    received,
  ) as unknown as EsmFile
  // esm-spec §9.3: the referenced document's `enum` ops resolve against ITS
  // OWN `enums` block, here, while that block is still at hand. The mounting
  // document's block is a different one and `enums` do not merge across a
  // mount, so an importer declaring an enum of the same name cannot change what
  // the leaf computes. The leaf's own nested mounts were lowered at their own
  // edges above.
  let out: EsmFile
  try {
    out = lowerMountedDocumentEnums(expanded)
  } catch (e) {
    if (!(e instanceof EnumLoweringError)) throw e
    throw new EsmMachineryError(
      e.code,
      `${mountLabel}: ${e.message} — an \`enum\` op in a mounted file resolves against that file's own \`enums\` block (esm-spec §9.3)`,
    )
  }
  // esm-spec §4.7 "Mount-edge index-set renaming", pipeline step 2. The
  // referenced document has now resolved in its OWN scope — its imports, this
  // edge's `bindings` and injection, its metaparameter close and fold, the
  // §9.6.3 fixpoint — so its `index_sets` are the post-resolution vocabulary
  // the edge's `index_set_rename` speaks. Scoped to what THIS document declares
  // and imports: an axis that reached the registry only through a mount nested
  // inside it is renamed (or not) at that nested edge. Absent or empty ⇒
  // identity, so an edge that does not use the field resolves exactly as
  // before.
  const nestedAxes = foldNestedIndexSets(out, leafRegistry, file, leafEnv)
  applyMountIndexSetRename(out, indexSetRename, `${mountForm} ref '${ref}'`, nestedAxes)
  return { doc: out, nestedAxes }
}

/** The name of a document's one top-level component, or `''` when it has several or none. */
function soleComponentName(doc: EsmFile): string {
  const names = [...Object.keys(doc.models ?? {}), ...Object.keys(doc.reaction_systems ?? {})]
  return names.length === 1 ? names[0]! : ''
}

/**
 * What reaches a mount edge from above. The bindings are kept as two maps because
 * they travel differently (esm-spec §4.7 "Bindings reach through an assembly"):
 *
 * - `api` — the load's loader-API bindings (§9.7.6 site 4). They reach EVERY
 *   depth unchanged; each edge backfills the names its own leaf declares.
 * - `forwarded` — edge `bindings` an enclosing edge wrote for a name its leaf
 *   did not declare but a document that leaf mounts does. Each stops at the
 *   first document on its mount path that declares the name.
 *
 * `received` gives the coupling transforms the component under each key
 * receives (§10.4).
 */
interface MountMeta {
  readonly api: Readonly<Record<string, number>>
  readonly forwarded: Readonly<Record<string, number>>
  readonly received: (name: string) => ReceivedTransforms
}

const NO_MOUNT_META: MountMeta = { api: {}, forwarded: {}, received: () => ReceivedTransforms.NONE }

/** `meta` for the subsystems of the component `name`. */
function belowComponent(meta: MountMeta, name: string): MountMeta {
  const received = meta.received(name)
  return { ...meta, received: (subsystem) => received.below(subsystem) }
}

/**
 * esm-spec §4.7 "Bindings reach through an assembly", for one edge to `leaf`:
 * the `MountMeta` the leaf hands its OWN mount edges, and the
 * declared-through-mounts set the leaf's site-4 check needs.
 *
 * `api` passes through unchanged. The new `forwarded` is (a) the entries
 * forwarded to this edge whose name the leaf does NOT declare — a declared one
 * closes here and goes no further — overridden by (b) this edge's own
 * `bindings` whose name the leaf does not declare but a document in its mount
 * tree does. A name neither the leaf nor its mount tree declares is left to the
 * leaf's site-4 check, which reports it as `operator_import_unknown_name`.
 *
 * The mount tree is read only when (b) can be non-empty, i.e. when the edge
 * binds a name the leaf does not declare, so an ordinary mount pays no extra
 * reads. It is read on the AUTHORED leaf, before its nested mounts are inlined,
 * through `read` — the loader's own reader, so a nested remote ref (or a
 * relative one inside a URL-loaded leaf) is found exactly where the load will
 * fetch it.
 */
function forwardThroughLeaf(
  leaf: EsmFile,
  refBasePath: string,
  bindings: Readonly<Record<string, number>>,
  meta: MountMeta,
  read: SyncRefReader,
): { leafMeta: Omit<MountMeta, 'received'>; mountDeclared: ReadonlySet<string> | undefined } {
  const declared = (leaf as { metaparameters?: Record<string, unknown> }).metaparameters ?? {}
  const declares = (k: string): boolean => Object.prototype.hasOwnProperty.call(declared, k)
  const forwarded: Record<string, number> = {}
  for (const [k, v] of Object.entries(meta.forwarded)) if (!declares(k)) forwarded[k] = v
  const undeclared = Object.keys(bindings).filter((k) => !declares(k))
  let mountDeclared: ReadonlySet<string> | undefined
  if (undeclared.length > 0) {
    mountDeclared = collectMountDeclaredMetaparameters(leaf, refBasePath, {
      readRef: (ref, base) => ({ text: read(ref, base), base: refBaseOf(ref, base) }),
    })
    for (const k of undeclared) if (mountDeclared.has(k)) forwarded[k] = bindings[k]!
  }
  return { leafMeta: { api: meta.api, forwarded }, mountDeclared }
}

/**
 * A mounted leaf's own CLOSED metaparameter environment: its declared integer
 * `default`s overlaid with this edge's folded `bindings` (esm-spec §9.7.6 site
 * 3), read BEFORE `resolveTemplateMachinery` consumes the block.
 *
 * This is the fold environment for every §4.7 contribution that lands in the
 * LEAF's registry — its own nested mounts' axes. esm-spec §4.7 makes the rule
 * explicit: a merge folds against the environment of whatever registry it lands
 * in. Folding a leaf's nested contribution against the ROOT's environment
 * instead let an assembler's unrelated metaparameter of the same name size an
 * axis the leaf owns.
 */
function leafClosedEnv(leaf: EsmFile, bindings: Record<string, number>): Record<string, number> {
  const env: Record<string, number> = {}
  const decls = (leaf as { metaparameters?: unknown }).metaparameters
  if (typeof decls === 'object' && decls !== null && !Array.isArray(decls)) {
    for (const [name, d] of Object.entries(decls as Record<string, unknown>)) {
      // Only the names the leaf DECLARES — the same filter §9.7.6 site 4
      // applies to the backfill — each at its default, overlaid by the binding
      // that closes it when there is one (site 3: the binding wins).
      if (typeof d === 'object' && d !== null) {
        const def = (d as { default?: unknown }).default
        if (typeof def === 'number' && Number.isInteger(def)) env[name] = def
      }
      const bound = bindings[name]
      if (bound !== undefined) env[name] = bound
    }
  }
  return env
}

/**
 * The fold environment for everything a mounted leaf's OWN mounts contribute
 * (esm-spec §4.7 "Which environment a contribution folds against"): the
 * ENCLOSING environment, overlaid with the leaf's CLOSED one.
 *
 * The leaf's environment holds only the names it DECLARES, so an outer
 * metaparameter the leaf never declared cannot size an axis the leaf owns, and a
 * name ONLY an outer scope declares still folds against that outer scope. Without
 * the overlay one resolved document disagrees with itself — an axis the leaf
 * declares folds to the bound value, an axis its own nested mount contributes to
 * the unbound default.
 */
function childFoldEnv(
  enclosing: Readonly<Record<string, number>>,
  leafClosed: Readonly<Record<string, number>>,
): Readonly<Record<string, number>> {
  return { ...enclosing, ...leafClosed }
}

/**
 * Land the contributions a mounted leaf's OWN nested mounts staged, now that
 * the leaf has CLOSED, and return the axes that were theirs alone, each with
 * the edge to rename it at. `file` is the leaf, which carries those mounts.
 *
 * The other half of the inline/merge split at a mount edge: the nested content
 * was spliced in early so the §9.6.3 fixpoint could lower through it, and its
 * `index_sets` were held back until this leaf's §9.7.6 close. They arrive here,
 * folded against the leaf's own closed environment and compared deep-equal
 * against a registry whose sizes that close has already folded.
 *
 * Splitting the names out is also what lets one edge answer esm-spec §4.7's two
 * opposite questions about `index_set_rename` correctly:
 *
 * - an axis ONLY a nested mount declares is NOT this edge's to rename
 *   ("Renaming is per edge … an axis reaching the registry through a mount
 *   *nested inside* the referenced document is renamed (or not) at that nested
 *   edge"), so naming it here is `subsystem_index_set_rename_unknown_name`;
 * - an axis the leaf declares ITSELF is this edge's to rename even where a
 *   nested mount declares a deep-equal one, because the §4.7 merge has made
 *   those one axis — the rename then covers the whole resolved leaf, nested
 *   component `shape` entries included, and the registry ends with the new name
 *   only.
 *
 * A nested contribution whose name the leaf also declares is therefore dropped
 * when the two are deep-equal (idempotent redeclaration) and is
 * `subsystem_index_set_conflict` when they are not.
 */
function foldNestedIndexSets(
  out: EsmFile,
  leafRegistry: AxisRegistry,
  file: string,
  leafEnv: Readonly<Record<string, number>>,
): Map<string, NestedAxisEdge[]> {
  const nestedAxes = new Map<string, NestedAxisEdge[]>()
  if (leafRegistry.origins.size === 0) return nestedAxes
  const root = out as unknown as Record<string, unknown>
  const isets = isPlainObject(root.index_sets) ? root.index_sets : {}
  for (const [n, origins] of leafRegistry.origins) {
    if (!mergeIndexSet(isets, n, leafRegistry.sets[n], origins[0]!, leafEnv)) continue
    // An axis from deeper still is renamed at the deepest edge.
    nestedAxes.set(
      n,
      origins.flatMap(({ nested, ref, key }) => nested ?? [{ file, ref, key }]),
    )
  }
  root.index_sets = isets
  return nestedAxes
}

/**
 * Which of esm-spec §4.7's two attachment points a `{ ref }` mount edge sits
 * at: a `subsystems.<k>` entry, or a top-level `models.<k>` entry.
 *
 * "Two mount forms, one mechanism" — the forms differ ONLY in where the mounted
 * component lands, and a binding MUST NOT make them differ otherwise. So this
 * steers diagnostic wording and nothing else: both forms run the one edge
 * pipeline in `resolveRefEdge` / `resolveRefDocument`.
 */
type MountForm = 'subsystem' | 'top-level model' | 'top-level reaction system'

/** The block a mount edge of `mountForm` sits in, for diagnostics and labels. */
function mountFormBlock(mountForm: MountForm): string {
  switch (mountForm) {
    case 'subsystem':
      return 'subsystems'
    case 'top-level model':
      return 'models'
    case 'top-level reaction system':
      return 'reaction_systems'
  }
}

/**
 * Ref-edge fields a `{ ref, ... }` subsystem entry may carry.
 */
interface RefEdge {
  ref?: string
  /** The component a top-level edge selects from a leaf that declares several. */
  model?: string
  reaction_system?: string
  bindings?: unknown
  operator_imports?: unknown
  /** esm-spec §4.7 "Mount-edge index-set renaming" — index-set name → importer-visible name. */
  index_set_rename?: unknown
  /** esm-spec §4.7 — ordered host index sets over which the component is lifted. */
  lift_over?: unknown
  /** esm-spec §4.7 "Binding a data source's location at the mount" — placeholder → text. */
  url_substitutions?: unknown
}

/**
 * Shared ref-edge skeleton for model and reaction-system resolution:
 * cycle-check the edge, load and parse the referenced document, resolve its
 * §9.7 machinery against this edge's bindings / injected imports, then hand
 * the parsed document (plus its own base directory, for recursive resolution)
 * to `inline` for component extraction. `ref` is passed explicitly (the caller
 * has already established `sub.ref` is present), so no non-null assertion on
 * the optional `RefEdge.ref` field is needed here.
 */
/**
 * The working precision a ROOT that declares no `domain.element_type` evaluates
 * in (esm-spec §11.3). A MOUNTED document that declares none adopts its
 * mounter's instead (esm-spec §4.7 "Working precision crosses a mount").
 */
const DEFAULT_ELEMENT_TYPE = 'Float64'

/** The `domain.element_type` a document declares, if it declares one. */
function declaredElementType(doc: unknown): string | undefined {
  const domain = (doc as { domain?: { element_type?: unknown } } | null)?.domain
  const et = domain?.element_type
  return typeof et === 'string' ? et : undefined
}

/**
 * The `element_type_uncarried` refusal: what the leaf declares, why the
 * component cannot carry it, what the mounting document's precision is (a
 * precision name or `unspecified`), and how to fix it.
 */
function elementTypeUncarriedMessage(
  where: string,
  leaf: string,
  enclosing: string,
  at: string,
): string {
  const mounter =
    enclosing === 'unspecified'
      ? 'The document mounting it has unspecified precision (neither it nor any document ' +
        'mounting it declares `domain.element_type`; esm-spec §11.3.3)'
      : `The document mounting it evaluates in ${enclosing}`
  return (
    `${where}: the mounted document declares \`domain.element_type: "${leaf}"\`, but the ` +
    `component is, or carries, a reaction system${at} whose species and parameters cannot ` +
    `declare a precision of their own. ${mounter}, so the mount cannot keep the leaf's ` +
    `precision (esm-spec §4.7 "Working precision crosses a mount"). Declare ` +
    `\`domain.element_type: "${leaf}"\` on the mounting document, or remove it from the leaf`
  )
}

/**
 * Carry a mounted document's declared working precision onto the components it
 * splices in (esm-spec §4.7 "Working precision crosses a mount").
 *
 * Nothing is written for a leaf that declares no precision (it adopts the
 * mounting document's), nor for one whose declaration equals the mounting
 * document's EFFECTIVE precision. Otherwise every variable of the component,
 * and of every subsystem it carries at any depth, that declares no
 * `element_type` of its own gets the leaf's; a reaction system cannot carry it
 * and is refused with `element_type_uncarried`.
 */
function carryMountedElementType(
  parsed: EsmFile,
  leaf: string | undefined,
  enclosing: string,
  ref: string,
  pointer: string,
): void {
  if (leaf === undefined || leaf === enclosing) return
  const stamp = (system: unknown, path: string): void => {
    if (system === null || typeof system !== 'object' || Array.isArray(system)) return
    const sys = system as {
      species?: unknown
      reactions?: unknown
      variables?: Record<string, Record<string, unknown>>
      subsystems?: Record<string, unknown>
    }
    if (sys.species !== undefined || sys.reactions !== undefined) {
      const at = path ? ` (subsystem '${path}')` : ''
      throw new RefLoadError(
        ref,
        undefined,
        ERROR_CODES.ELEMENT_TYPE_UNCARRIED,
        elementTypeUncarriedMessage(`mount of '${ref}'`, leaf, enclosing, at),
        pointer,
      )
    }
    for (const decl of Object.values(sys.variables ?? {})) {
      if (decl && typeof decl === 'object' && decl.element_type === undefined) {
        decl.element_type = leaf
      }
    }
    for (const [name, sub] of Object.entries(sys.subsystems ?? {})) {
      stamp(sub, path ? `${path}.${name}` : name)
    }
  }
  for (const section of ['models', 'reaction_systems'] as const) {
    const comps = (parsed as unknown as Record<string, unknown>)[section]
    if (comps === null || typeof comps !== 'object' || Array.isArray(comps)) continue
    for (const comp of Object.values(comps as Record<string, unknown>)) stamp(comp, '')
  }
}

/**
 * The private key a mounted component carries its leaf's resolved
 * `data_sources` under, from `resolveRefEdge` to the mounting document's
 * `hoistMountedDataSources`. A symbol, so it is invisible to `Object.entries`
 * and to `toJson` and can never survive a load.
 */
const HOISTED_SOURCES = Symbol('esm.mountedDataSources')

/**
 * Resolve a mounted leaf's `data_sources` against its own directory (§8.2.1)
 * and attach them to the component(s) the edge is about to splice in.
 */
function stashMountedDataSources(parsed: EsmFile, refBasePath: string, edge: string): void {
  const resolved = (resolveDataSourceUrls(parsed, refBasePath) ?? parsed) as {
    data_sources?: unknown
  }
  const sources = resolved.data_sources
  if (sources === null || typeof sources !== 'object' || Array.isArray(sources)) return
  if (Object.keys(sources).length === 0) return
  for (const section of ['models', 'reaction_systems'] as const) {
    const comps = (parsed as unknown as Record<string, unknown>)[section]
    if (comps === null || typeof comps !== 'object' || Array.isArray(comps)) continue
    for (const comp of Object.values(comps as Record<string, unknown>)) {
      if (comp !== null && typeof comp === 'object') {
        ;(comp as Record<symbol, unknown>)[HOISTED_SOURCES] = { edge, sources }
      }
    }
  }
}

/**
 * Merge every mounted component's carried `data_sources` into `doc`, the
 * document that mounts it (esm-spec §4.7 "A mounted document's data sources"),
 * at either mount form and any depth of inline subsystems.
 *
 * The mounting document's OWN entry wins a name clash. Two mounts that
 * contribute the same name must contribute IDENTICAL entries — structurally
 * equal JSON, every field, after substitution and location resolution — and
 * merge once (a diamond); otherwise the load fails with
 * `data_source_merge_conflict` naming the source and both edges, since letting
 * either win would make which bytes a model reads depend on mount order.
 */
function hoistMountedDataSources(doc: EsmFile): void {
  const found: Array<{ edge: string; sources: Record<string, unknown> }> = []
  const collect = (system: unknown): void => {
    if (system === null || typeof system !== 'object') return
    const o = system as Record<string | symbol, unknown>
    const carried = o[HOISTED_SOURCES]
    if (carried !== undefined) {
      found.push(carried as { edge: string; sources: Record<string, unknown> })
      delete o[HOISTED_SOURCES]
    }
    const subs = o['subsystems']
    if (subs !== null && typeof subs === 'object' && !Array.isArray(subs)) {
      for (const sub of Object.values(subs as Record<string, unknown>)) collect(sub)
    }
  }
  for (const section of ['models', 'reaction_systems'] as const) {
    const comps = (doc as unknown as Record<string, unknown>)[section]
    if (comps === null || typeof comps !== 'object' || Array.isArray(comps)) continue
    for (const comp of Object.values(comps as Record<string, unknown>)) collect(comp)
  }
  if (found.length === 0) return
  const holder = doc as unknown as Record<string, unknown>
  const existing = holder['data_sources']
  const dst: Record<string, unknown> =
    existing !== null && typeof existing === 'object' && !Array.isArray(existing)
      ? { ...(existing as Record<string, unknown>) } // never mutate a caller-held block
      : {}
  const own = new Set(Object.keys(dst))
  const firstEdge = new Map<string, string>()
  for (const { edge, sources } of found) {
    for (const [k, v] of Object.entries(sources)) {
      if (own.has(k)) continue
      const prev = firstEdge.get(k)
      if (prev === undefined) {
        dst[k] = v
        firstEdge.set(k, edge)
      } else if (!deepEqual(dst[k], v)) {
        throw new EsmDiagnosticError(
          ERROR_CODES.DATA_SOURCE_MERGE_CONFLICT,
          `data source '${k}' is contributed by two mounts with different entries — ${prev} and ${edge} — after url_substitutions and location resolution (esm-spec §4.7 "A mounted document's data sources"). Give them different names, bind them alike, or declare '${k}' in the mounting document to override both.`,
        )
      }
    }
  }
  holder['data_sources'] = dst
}

function resolveRefEdge(
  sub: RefEdge,
  ref: string,
  subName: string,
  basePath: string,
  resolving: Set<string>,
  refChain: string[],
  read: SyncRefReader,
  pointer: string,
  inline: (mounted: MountedDocument) => void,
  meta: MountMeta,
  mountForm: MountForm = 'subsystem',
  resolveNestedMounts?: (
    leaf: EsmFile,
    leafRegistry: AxisRegistry,
    refBasePath: string,
    leafEnv: Readonly<Record<string, number>>,
    leafPrecision: string,
    leafMeta: MountMeta,
  ) => void,
  enclosingEnv: Readonly<Record<string, number>> = {},
  precision: string = DEFAULT_ELEMENT_TYPE,
): void {
  const chainKey = normalizeRef(ref, basePath)

  // Check for circular references
  if (resolving.has(chainKey)) {
    throw new CircularReferenceError([...refChain, subName, ref])
  }

  resolving.add(chainKey)
  try {
    let content: string
    try {
      // esm-spec §4.7: a standard-library ref reads the bundled lib/, whatever
      // reader the caller supplied.
      const std = classifyStdRef(ref, basePath)
      if (std !== undefined) {
        try {
          content = readStdRef(ref, std)
        } catch (error) {
          throw new RefLoadError(ref, error instanceof Error ? error : new Error(String(error)))
        }
      } else {
        content = read(ref, basePath)
      }
    } catch (error) {
      // Re-throw with the offending mount's pointer attached.
      if (error instanceof RefLoadError) {
        throw new RefLoadError(error.ref, undefined, error.code, error.message, pointer)
      }
      throw error
    }
    const refBasePath = refBaseOf(ref, basePath)
    let refDoc: EsmFile
    try {
      // esm-spec §1.2.1: Markdown, Typst or JSON by the target's extension.
      refDoc = decodeDocument(content, chainKey) as EsmFile
    } catch (error) {
      // A removed operator keeps its own code; any other refused read is a
      // failure of THIS edge, at the offending mount.
      if (error instanceof EsmDiagnosticError && error.code === ERROR_CODES.REMOVED_OP) throw error
      throw new RefLoadError(
        ref,
        undefined,
        ERROR_CODES.UNRESOLVED_SUBSYSTEM_REF,
        `${mountFormBlock(mountForm)}.${subName} ref '${ref}' did not parse: ${error instanceof Error ? error.message : String(error)}`,
        pointer,
      )
    }
    // Same wire boundary as the root (docs/content/rfcs/faq-node-rename.md §5.2).
    prepareDocumentOps(refDoc)
    rejectDeclarationKeyFindings(refDoc)
    // esm-spec §4.7 "Working precision crosses a mount": read before resolution
    // can consume the leaf's `domain`. The leaf's own edges compare against ITS
    // effective precision; this edge compares against the mounting document's.
    const leafPrecision = declaredElementType(refDoc)
    const leafEffective = leafPrecision ?? precision
    const mounted = resolveRefDocument(
      refDoc,
      ref,
      chainKey,
      refBasePath,
      readEdgeBindings(sub, `${mountFormBlock(mountForm)}.${subName}`),
      readEdgeInjectedImports(sub, basePath),
      sub.index_set_rename,
      meta,
      mountForm,
      resolveNestedMounts
        ? (leaf, leafRegistry, leafEnv, leafMeta) =>
            resolveNestedMounts(leaf, leafRegistry, refBasePath, leafEnv, leafEffective, leafMeta)
        : undefined,
      enclosingEnv,
      read,
      meta.received(subName),
      sub.model ?? sub.reaction_system,
    )
    const parsed = mounted.doc
    carryMountedElementType(parsed, leafPrecision, precision, ref, pointer)
    // esm-spec §4.7 "Binding a data source's location at the mount", at BOTH
    // mount forms (this skeleton serves both): bind the leaf's `{name}`
    // placeholders on the document as resolved at this edge, a leading value
    // anchoring on THIS (the mounting) document's directory.
    applyMountUrlSubstitutions(parsed, sub.url_substitutions, basePath, `${mountForm} ref '${ref}'`)
    // esm-spec §4.7 "A mounted document's data sources": the leaf's
    // `data_sources` — its own and those its nested mounts already merged into
    // it, with this edge's substitutions applied — resolve against the LEAF's
    // directory (§8.2.1), then ride on the component this edge splices in, to
    // be merged into the MOUNTING document by `hoistMountedDataSources`.
    stashMountedDataSources(
      parsed,
      refBasePath,
      `${mountFormBlock(mountForm)}.${subName} (ref '${ref}')`,
    )
    inline(mounted)
  } finally {
    resolving.delete(chainKey)
  }
}

/**
 * Shared subsystem-map walk for model and reaction-system resolution: for each
 * subsystem entry, either resolve its `ref` edge (`onRef`, given the parsed +
 * lowered referenced document and its base directory) or — when the entry
 * carries no `ref` — recurse into it (`onRecurse`). This is the one place the
 * two otherwise-parallel `resolveModelRefs` / `resolveReactionSystemRefs` loops
 * are unified; only the per-kind component extraction differs and is supplied
 * by the callbacks.
 */
function walkSubsystemRefs(
  subsystems: Record<string, unknown>,
  basePath: string,
  resolving: Set<string>,
  refChain: string[],
  read: SyncRefReader,
  pointer: string,
  onRef: (
    mounted: MountedDocument,
    ctx: { subName: string; ref: string; pointer: string; edge: RefEdge },
  ) => void,
  onRecurse: (subsystem: unknown, subName: string, pointer: string) => void,
  meta: MountMeta,
  rootEnv: Readonly<Record<string, number>>,
  precision: string,
): void {
  // `rootEnv` is the ENCLOSING environment for each leaf mounted here: the base
  // its own nested contributions fold against, overlaid with the leaf's closed
  // one (esm-spec §4.7 "Which environment a contribution folds against").
  for (const [subName, subsystem] of Object.entries(subsystems)) {
    const sub = subsystem as RefEdge
    // esm-spec §4.7 `${VAR}` expansion, once, where the ref leaves the document:
    // `resolveRefEdge` derives the cycle key, the remote/local classification
    // and the read from this one string, so they cannot disagree.
    const ref = typeof sub.ref === 'string' ? expandRefEnv(sub.ref) : sub.ref
    const subPointer = `${pointer}/subsystems/${pointerToken(subName)}`
    if (ref) {
      resolveRefEdge(
        sub,
        ref,
        subName,
        basePath,
        resolving,
        refChain,
        read,
        subPointer,
        (mounted) => {
          onRef(mounted, { subName, ref, pointer: subPointer, edge: sub })
        },
        meta,
        'subsystem',
        // The leaf's own nested mounts, of EITHER form — the mounted file may
        // itself be an ASSEMBLY, whose own `models.<k>` entries are `{ ref }`
        // mount edges, and esm-spec §4.7 "Two mount forms, one mechanism"
        // forbids answering an assembly differently at the two. They resolve
        // inside `resolveRefDocument`, ahead of this edge's §9.7.10 injection
        // and the §9.6.3 fixpoint, so the fixpoint reaches their
        // rewrite-targets (issue #311) and so `onRef`'s extraction cannot pick
        // an UNRESOLVED `{ ref }` edge and splice it in as the component.
        // `leafEnv` is this leaf's fold environment — the enclosing one
        // overlaid with the leaf's closed one (see `childFoldEnv`).
        (leaf, leafRegistry, leafBasePath, leafEnv, leafPrecision, leafMeta) =>
          resolveLeafNestedMounts(
            leaf,
            leafRegistry,
            leafBasePath,
            resolving,
            [...refChain, subName],
            read,
            subPointer,
            leafMeta,
            leafEnv,
            leafPrecision,
          ),
        rootEnv,
        precision,
      )
    } else {
      // Even without a ref, recurse into nested subsystems.
      onRecurse(subsystem, subName, subPointer)
    }
  }
}

/**
 * Is this `subsystems.<k>` entry a `{ ref }` MOUNT EDGE? Any `ref` string: the
 * async prefetch's classifier for a `subsystems` map.
 */
function isSubsystemMountEdge(sub: unknown): boolean {
  return typeof (sub as RefEdge | null)?.ref === 'string'
}

/**
 * Is this top-level `models.<k>` entry a bare `{ ref }` MOUNT EDGE rather than
 * an inline component?
 *
 * The schema gives `models.<k>` `oneOf [Model, SubsystemRef]`, and the two are
 * told apart the same way Rust and Python tell them apart: a `ref` string with
 * no inline `variables`. A component that merely happens to carry a `ref`-named
 * field is not a mount.
 */
function isTopLevelMountEdge(model: Model | SubsystemRef): model is SubsystemRef & RefEdge {
  const m = model as (RefEdge & { variables?: unknown }) | null
  return (
    m !== null && typeof m === 'object' && typeof m.ref === 'string' && m.variables === undefined
  )
}

/**
 * Is this top-level `reaction_systems.<k>` entry a bare `{ ref }` MOUNT EDGE
 * rather than an inline reaction system? A `ref` string and no `species`, the
 * discriminator Julia and Rust use for this form.
 */
function isTopLevelReactionSystemMountEdge(rs: unknown): rs is SubsystemRef & RefEdge {
  const r = rs as (RefEdge & { species?: unknown }) | null
  return r !== null && typeof r === 'object' && typeof r.ref === 'string' && r.species === undefined
}

/**
 * One of esm-spec §4.7's two top-level attachment points: a `models.<k>` or a
 * `reaction_systems.<k>` entry. "Two mount forms, one mechanism": both run the
 * same edge pipeline and differ only in which block the leaf's component comes
 * from and lands in, and in the selector key naming one of several.
 */
interface TopLevelMountForm {
  block: 'models' | 'reaction_systems'
  selector: 'model' | 'reaction_system'
  /** What the form mounts, as diagnostics name it. */
  noun: 'model' | 'reaction system'
  mountForm: MountForm
}

const MODEL_MOUNT: TopLevelMountForm = {
  block: 'models',
  selector: 'model',
  noun: 'model',
  mountForm: 'top-level model',
}

const REACTION_SYSTEM_MOUNT: TopLevelMountForm = {
  block: 'reaction_systems',
  selector: 'reaction_system',
  noun: 'reaction system',
  mountForm: 'top-level reaction system',
}

/**
 * The component a top-level mount of `form` splices in: the leaf's single
 * component of the form's kind (`models` or `reaction_systems`), or the one the
 * edge's selector (`model` / `reaction_system`) names. Only the form's own
 * block is consulted, so a leaf carrying one model beside a reaction system
 * mounts that model at `models.<k>`. A leaf with none, an ambiguous leaf and an
 * unknown selector are `unresolved_subsystem_ref` at the mount pointer at both
 * forms, which is what Julia raises there.
 */
function extractTopLevelComponent(
  form: TopLevelMountForm,
  parsed: EsmFile,
  edge: RefEdge,
  ref: string,
  pointer: string,
): unknown {
  const noun = form.noun
  const components = ((parsed as unknown as Record<string, unknown>)[form.block] ?? {}) as Record<
    string,
    unknown
  >
  const names = Object.keys(components)
  const available = [...names].sort().join(', ')
  const fail = (message: string): never => {
    throw new RefLoadError(ref, undefined, ERROR_CODES.UNRESOLVED_SUBSYSTEM_REF, message, pointer)
  }
  if (names.length === 0) {
    fail(`top-level ${noun} ref '${ref}' resolves to a file with no ${form.block} block`)
  }
  const sel = (edge as Record<string, unknown>)[form.selector]
  if (typeof sel === 'string') {
    // An own-property test: the leaf's block is a plain JSON object, so `in`
    // would also accept `Object.prototype` keys such as 'constructor'.
    if (!Object.hasOwn(components, sel)) {
      fail(`top-level ${noun} ref '${ref}' has no ${noun} '${sel}' (available: ${available})`)
    }
    return components[sel]
  }
  if (names.length > 1) {
    fail(
      `top-level ${noun} ref '${ref}' resolves to a file with several ${form.block} ` +
        `(${available}); name one with the \`${form.selector}\` selector`,
    )
  }
  return components[names[0] as string]
}

function liftedTopLevelNames(file: EsmFile): ReadonlySet<string> {
  const lifted = new Set<string>()
  for (const [name, model] of Object.entries(file.models ?? {})) {
    if (isTopLevelMountEdge(model) && Object.hasOwn(model, 'lift_over')) lifted.add(name)
  }
  for (const [name, system] of Object.entries(file.reaction_systems ?? {})) {
    if (isTopLevelReactionSystemMountEdge(system) && Object.hasOwn(system, 'lift_over')) {
      lifted.add(name)
    }
  }
  return lifted
}

/**
 * Inline one top-level `models.<k>` or `reaction_systems.<k>` `{ ref }` mount
 * edge (esm-spec §4.7 "Two mount forms, one mechanism"); `form` says which.
 *
 * A top-level mount and a `subsystems.<k>` mount "differ only in where the
 * mounted component lands", and a binding MUST NOT make them differ otherwise —
 * so this does not re-implement the edge pipeline. It calls the same
 * `resolveRefEdge` / `resolveRefDocument` the subsystem walk calls, which runs
 * the normative order: the leaf resolves in its OWN scope (library gates, this
 * edge's `bindings` and §9.7.10 injection, its metaparameter close and fold,
 * the §9.6.3 fixpoint), then this edge's `index_set_rename` applies to the
 * resolved leaf, then the renamed `index_sets` merge into THIS document's
 * registry under the deep-equal-or-`subsystem_index_set_conflict` rule.
 *
 * Where it differs is what §4.7 says differs: the component lands as a TOP-LEVEL
 * system of the assembling document under the mount key — which is what lets a
 * coupled document name its components by file and have `<key>.<var>` coupling
 * endpoints resolve with no rewriting — and its inline `tests` are dropped,
 * because a test is an assertion about the leaf under the leaf's own standalone
 * conditions and this document may couple it (§6.6).
 *
 * The leaf's own nested refs then resolve through `resolveModelRefs` in the
 * LEAF's directory, so the index-set merge composes transitively — and so do
 * the leaf's OWN top-level mounts, through `inlineNestedTopLevelMounts` below.
 */
function inlineTopLevelRef(
  form: TopLevelMountForm,
  file: EsmFile,
  name: string,
  edge: SubsystemRef & RefEdge,
  basePath: string,
  resolving: Set<string>,
  registry: AxisRegistry,
  read: SyncRefReader,
  pointer: string,
  meta: MountMeta,
  rootEnv: Readonly<Record<string, number>>,
  refChain: readonly string[],
  precision: string,
  hostIndexSets: EsmFile['index_sets'],
  lifted: ReadonlySet<string>,
): void {
  const ref = expandRefEnv(edge.ref as string) // esm-spec §4.7 `${VAR}` expansion
  resolveRefEdge(
    edge,
    ref,
    name,
    basePath,
    resolving,
    [...refChain],
    read,
    pointer,
    (mounted) => {
      const parsed = mounted.doc
      // The leaf's OWN nested mounts — of either form, including a top-level
      // `models.<k>` edge, because an assembly may be mounted by another
      // assembly — have ALREADY resolved, inside `resolveRefDocument` above and
      // ahead of the fixpoint (issue #311). Without that,
      // `Object.entries(parsed.models)[0]` below would pick the leaf's
      // UNRESOLVED `{ ref }` edge and splice it in as if it were the component,
      // and a mount cycle would never reach the `resolving` check at all.
      //
      // esm-spec §4.7 "Index-set merge", at either mount form: the resolved
      // leaf's document-scoped axes join this document's registry, so the
      // assembly may shape its coupling over them without redeclaring them.
      const resolved = extractTopLevelComponent(form, parsed, edge, ref, pointer)
      liftMounted(
        resolved,
        meta.received(name),
        edge,
        parsed.index_sets,
        hostIndexSets,
        rootEnv,
        `${form.block}.${name} (ref '${ref}')`,
        lifted,
        name,
      )
      mergeSubsystemIndexSets(registry, mounted, edge, ref, rootEnv)

      // esm-spec §6.6: inline tests do NOT cross a mount edge.
      delete (resolved as { tests?: unknown }).tests
      const block = (file as unknown as Record<string, Record<string, unknown> | undefined>)[
        form.block
      ]
      if (block) block[name] = resolved
    },
    meta,
    form.mountForm,
    // `leafEnv` is this leaf's fold environment, as for the subsystem form.
    (leaf, leafRegistry, leafBasePath, leafEnv, leafPrecision, leafMeta) =>
      resolveLeafNestedMounts(
        leaf,
        leafRegistry,
        leafBasePath,
        resolving,
        [...refChain, name],
        read,
        pointer,
        leafMeta,
        leafEnv,
        leafPrecision,
      ),
    rootEnv,
    precision,
  )
}

/**
 * The ROOT components — `"models.<name>"` / `"reaction_systems.<name>"` keys, the
 * `componentTemplates` key shape — that mount a `subsystems.<k>` `{ ref }` at
 * any depth, or that are a top-level `{ ref }` mount edge themselves.
 */
function componentsWithSubsystemRefs(file: EsmFile): Set<string> {
  const out = new Set<string>()
  const mounts = (comp: unknown): boolean => {
    if (comp === null || typeof comp !== 'object' || Array.isArray(comp)) return false
    const subs = (comp as { subsystems?: unknown }).subsystems
    if (subs === null || typeof subs !== 'object' || Array.isArray(subs)) return false
    for (const sub of Object.values(subs as Record<string, unknown>)) {
      if (sub === null || typeof sub !== 'object' || Array.isArray(sub)) continue
      if (typeof (sub as { ref?: unknown }).ref === 'string') return true
      if (mounts(sub)) return true
    }
    return false
  }
  for (const section of ['models', 'reaction_systems'] as const) {
    const comps = (file as unknown as Record<string, unknown>)[section]
    if (comps === null || typeof comps !== 'object' || Array.isArray(comps)) continue
    for (const [name, comp] of Object.entries(comps as Record<string, unknown>)) {
      const topLevel =
        section === 'models'
          ? isTopLevelMountEdge(comp as Model | SubsystemRef)
          : isTopLevelReactionSystemMountEdge(comp)
      if (topLevel || mounts(comp)) out.add(`${section}.${name}`)
    }
  }
  return out
}

/** The section and the name of a `componentTemplates` key. */
function splitComponentKey(key: string): ['models' | 'reaction_systems', string] {
  const dot = key.indexOf('.')
  return [key.slice(0, dot) as 'models' | 'reaction_systems', key.slice(dot + 1)]
}

/**
 * Finish each ROOT component that just had mounted content spliced into it:
 * merge the template definitions its mounted leaves brought into its registry
 * (esm-spec §9.6.4 rule 1), run the esm-spec §9.6.3 rewrite pass over it with
 * the definitions it and its inline subsystems declare, and expand it into the
 * typed image.
 *
 * THE REGISTRY. A mounted leaf keeps its references; each of its components
 * carries its match-less definitions on its own block (`mountedRegistries`).
 * `hoistMountedTemplates` merges every such block below the component into the
 * component's registry by the registry merge, bodies unchanged, each mounted
 * subtree's references following its own owner's renames. The merged block
 * replaces the component's `componentTemplates` entry, in the order emit
 * materializes a registry: authored entries first, then the closure of the
 * references, sorted. A top-level `{ ref }` mount's component brings its block
 * the same way, as its own registry.
 *
 * THE TYPED IMAGE. This binding's typed document is the expanded image
 * (`load*` runs `expandDocument`), so the spliced content's references are
 * expanded here, against the merged registry: a reference inside a subsystem
 * reads that subsystem's names, because the body is substituted into the
 * subsystem's own expression.
 *
 * WHY THE REWRITE PASS. In this binding `loadPath` / `loadString` do not
 * resolve `{ ref }` mounts — `resolveSubsystemRefs` is a separate entry point,
 * run after the load has already lowered the document — so a rule a component
 * declares in its own `operator_imports` never reached a
 * rewrite-target inside a component it mounts. That is issue #311's CONTROL
 * case, and §9.7.10 defines the mount-edge injection by reference to it ("as if
 * the target had added those entries to the end of its own
 * `operator_imports`"), so the two must agree.
 *
 * FROM WHERE. The load has already applied the component's definitions to its
 * own content and expanded it. The pass starts again from the component as it
 * stood before that (the `mountingSources` sidecar, {@link beforeLowering}), so
 * the component, its inline subsystems and its mounts are lowered together,
 * once, as in a binding that resolves mounts first. Only components recorded as
 * mounting a `{ ref }` before resolution are touched.
 */
function relowerThroughInlinedMounts(file: EsmFile, mountingComponents: Set<string>): void {
  if (mountingComponents.size === 0) return
  const sidecars = file as {
    componentTemplates?: Record<string, unknown>
    mountingSources?: Record<string, { source: unknown; loaded: unknown }>
    authoredTemplateNames?: Record<string, string[]>
  }
  const root = file as unknown as Record<string, unknown>
  for (const key of mountingComponents) {
    const [section, name] = splitComponentKey(key)
    const comps = root[section] as Record<string, unknown> | undefined
    const comp = comps?.[name]
    if (!comps || !isPlainObject(comp)) continue
    const known = sidecars.mountingSources?.[key]
    const work = deepClone(
      isPlainObject(known?.source) ? beforeLowering(comp, known.source, known.loaded) : comp,
    )
    const owners: SubsystemOwners = { paths: new Map(), mounted: new Set() }
    const renames = hoistMountedTemplates(work, name, owners)
    const block = work.operators
    // The coupling transforms the component receives resolve against its
    // registry too (esm-spec §10.4), which is complete only now.
    const received = ReceivedTransforms.of(file.coupling, name)
    renameTransforms(received.entries, renames)
    const asked = received.asked(block)
    if ((!isPlainObject(block) || Object.keys(block).length === 0) && asked.length === 0) {
      delete comp.operators
      delete comp[MOUNTED_KEY]
      continue
    }
    // A one-component document carrying just what the rewrite pass consults: the
    // version it gates on, the registry `where` constraints resolve against, and
    // the component with its rules attached. Sibling components are left out;
    // the pass is per component and must not re-check them here.
    const single: Record<string, unknown> = {
      esm: root.esm,
      index_sets: root.index_sets,
      enums: root.enums,
      [section]: { [name]: work },
      coupling: received.entries,
    }
    const lowered = lowerExpressionTemplates(single, { owners: new Map([[key, owners]]) })
    // The registry the component now carries, when mounted definitions joined
    // it (or it is a top-level mount, whose block the load never captured).
    if (renames !== undefined || sidecars.componentTemplates?.[key] === undefined) {
      const lcomp = (lowered[section] as Record<string, unknown>)[name] as Record<string, unknown>
      const authored = sidecars.authoredTemplateNames?.[key] ?? []
      const names = [...asked, ...(receivedTransformRefs(lowered).get(name) ?? [])]
      setComponentTemplates(file, key, registrySnapshot(lcomp, authored, names))
    }
    const expanded = lowerEnums(
      expandLoadedDocument(lowered, scopedShapes(file)) as unknown as EsmFile,
    ) as unknown as Record<string, unknown>
    const out = (expanded[section] as Record<string, unknown> | undefined)?.[name]
    if (isPlainObject(out)) {
      delete out.operators
      comps[name] = out
      rememberTemplateApplications({ [section]: { [name]: out } }, lowered)
    }
    const transforms = expanded.coupling as { transform: unknown }[]
    received.entries.forEach((entry, i) => {
      entry.transform = transforms[i]!.transform
      markBareApplication(entry, 'transform', bareApplication(transforms[i]!, 'transform'))
    })
    rememberTransformSources(received.entries, lowered.coupling)
  }
}

/**
 * The component `node` as it stood before the load applied its definitions
 * (`source`), its mounts taken from `node`. A field that no longer equals what
 * the load returned (`loaded`) was changed since and is taken from `node` too.
 */
function beforeLowering(
  node: Record<string, unknown>,
  source: Record<string, unknown>,
  loaded: unknown,
): Record<string, unknown> {
  const known = isPlainObject(loaded) ? loaded : {}
  const out: Record<string, unknown> = {}
  for (const [k, v] of Object.entries(node)) {
    out[k] = k in source && k in known && deepEqual(v, known[k]) ? source[k] : v
  }
  if (isPlainObject(node.subsystems) && isPlainObject(source.subsystems)) {
    const sources = source.subsystems
    const images = isPlainObject(known.subsystems) ? known.subsystems : {}
    out.subsystems = Object.fromEntries(
      Object.entries(node.subsystems).map(([k, sub]) => {
        const from = sources[k]
        const authored = isPlainObject(sub) && isPlainObject(from) && typeof from.ref !== 'string'
        return [k, authored ? beforeLowering(sub, from, images[k]) : sub]
      }),
    )
  }
  if (isPlainObject(source.operators)) out.operators = source.operators
  return out
}

/**
 * A component's registry as the load captures it (`parse.ts`
 * `captureComponentTemplates`): emit's materialization
 * ({@link materializeComponentBlock}, authored entries first, then the closure
 * of the references and of `roots`, sorted), then the rules that still carry
 * `match`.
 */
function registrySnapshot(
  comp: Record<string, unknown>,
  authored: readonly string[],
  roots: readonly string[],
): Record<string, unknown> {
  const { block } = materializeComponentBlock(comp, authored, roots)
  const own = comp.operators
  if (isPlainObject(own)) {
    for (const [n, d] of Object.entries(own)) {
      if (n in block) continue
      if (carriesMatch(d)) block[n] = d
    }
  }
  return deepClone(block)
}

/** Set (or, for an empty block, drop) one entry of the `componentTemplates` sidecar. */
function setComponentTemplates(file: EsmFile, key: string, block: Record<string, unknown>): void {
  const holder = file as { componentTemplates?: Record<string, unknown> }
  if (holder.componentTemplates === undefined) {
    if (Object.keys(block).length === 0) return
    Object.defineProperty(file, 'componentTemplates', {
      value: {},
      enumerable: false,
      writable: true,
      configurable: true,
    })
  }
  if (Object.keys(block).length === 0) {
    delete holder.componentTemplates![key]
  } else {
    holder.componentTemplates![key] = block
    // esm-spec §9.6.4 rule 8, §9.6.5: a component keeping an `operators` block
    // stamps the document at least 2.4.0, as the load and emit stamp it.
    const doc = file as unknown as Record<string, unknown>
    doc.esm = atLeastEmitVersion(doc.esm)
  }
}

/**
 * Inline every top-level `models.<k>` / `reaction_systems.<k>` `{ ref }` mount
 * edge a REFERENCED document carries of its own (esm-spec §4.7 "Two mount
 * forms, one mechanism": the form composes with itself).
 *
 * The leaf's mounts merge their axes into the LEAF's registry, not into the
 * mounting document's — step (1) of the edge pipeline is "the leaf resolves in
 * its OWN scope" — and the leaf's resulting registry is what the caller then
 * merges up under the deep-equal-or-`subsystem_index_set_conflict` rule. That
 * ordering is what makes a two-level mount indistinguishable from the same
 * component mounted directly, which is what §4.7 requires.
 *
 * `pointer` stays the MOUNTING document's pointer: a JSON Pointer names a
 * location in the document the caller handed us, and the leaf is a different
 * file, so the mount that brought the leaf in is the honest place to report.
 */
function inlineNestedTopLevelMounts(
  leaf: EsmFile,
  basePath: string,
  resolving: Set<string>,
  read: SyncRefReader,
  pointer: string,
  refChain: readonly string[],
  meta: MountMeta,
  rootEnv: Readonly<Record<string, number>>,
  registry: AxisRegistry,
  precision: string,
  hostIndexSets: EsmFile['index_sets'],
  lifted: ReadonlySet<string>,
): void {
  for (const [name, model] of Object.entries(leaf.models ?? {})) {
    if (!isTopLevelMountEdge(model)) continue
    inlineTopLevelRef(
      MODEL_MOUNT,
      leaf,
      name,
      model,
      basePath,
      resolving,
      registry,
      read,
      pointer,
      meta,
      rootEnv,
      refChain,
      precision,
      hostIndexSets,
      lifted,
    )
  }
  for (const [name, rs] of Object.entries(leaf.reaction_systems ?? {})) {
    if (!isTopLevelReactionSystemMountEdge(rs)) continue
    inlineTopLevelRef(
      REACTION_SYSTEM_MOUNT,
      leaf,
      name,
      rs,
      basePath,
      resolving,
      registry,
      read,
      pointer,
      meta,
      rootEnv,
      refChain,
      precision,
      hostIndexSets,
      lifted,
    )
  }
}

/**
 * Resolve a mounted leaf document's OWN nested mounts, of either §4.7 form, in
 * the leaf's directory and against a LEAF-LOCAL index-set registry.
 *
 * Runs from inside `resolveRefDocument`, BEFORE this edge's §9.7.10 injection
 * and the §9.6.3 fixpoint, so the fixpoint sees the components the leaf mounts
 * (issue #311). It shares the caller's path-scoped `resolving` set, so a self-
 * or mutually-mounting document is still a `CircularReferenceError` rather than
 * unbounded recursion. The registry is leaf-local and lands only after this
 * leaf's close, in `foldNestedIndexSets`.
 */
function resolveLeafNestedMounts(
  leaf: EsmFile,
  leafRegistry: AxisRegistry,
  refBasePath: string,
  resolving: Set<string>,
  refChain: readonly string[],
  read: SyncRefReader,
  pointer: string,
  meta: MountMeta,
  rootEnv: Readonly<Record<string, number>>,
  precision: string,
): void {
  const hostIndexSets = { ...leaf.index_sets }
  const lifted = liftedTopLevelNames(leaf)
  const bareReaders = liftedModels(leaf.models)
  inlineNestedTopLevelMounts(
    leaf,
    refBasePath,
    resolving,
    read,
    pointer,
    refChain,
    meta,
    rootEnv,
    leafRegistry,
    precision,
    hostIndexSets,
    lifted,
  )
  for (const [name, model] of Object.entries(leaf.models ?? {})) {
    resolveModelRefs(
      model as Model,
      refBasePath,
      resolving,
      [...refChain],
      leafRegistry,
      read,
      pointer,
      belowComponent(meta, name),
      rootEnv,
      precision,
      hostIndexSets,
      lifted,
    )
  }
  for (const [name, rs] of Object.entries(leaf.reaction_systems ?? {})) {
    resolveReactionSystemRefs(
      rs as ReactionSystem,
      refBasePath,
      resolving,
      [...refChain],
      read,
      pointer,
      belowComponent(meta, name),
      rootEnv,
      precision,
      hostIndexSets,
      lifted,
    )
  }
  refuseSiblingReads(leaf.models, bareReaders)
  hoistMountedDataSources(leaf)
}

/**
 * Recursively resolve refs in a Model's subsystems.
 */
function resolveModelRefs(
  model: Model | SubsystemRef,
  basePath: string,
  resolving: Set<string>,
  refChain: string[],
  registry: AxisRegistry,
  read: SyncRefReader,
  pointer: string,
  meta: MountMeta,
  rootEnv: Readonly<Record<string, number>>,
  precision: string,
  hostIndexSets: EsmFile['index_sets'],
  lifted: ReadonlySet<string>,
): void {
  // A bare `{ ref }` stub (SubsystemRef) has no subsystems to walk; the
  // top-level model union admits it under v0.8.0, but only a full Model
  // carries `subsystems`.
  if (!('subsystems' in model) || !model.subsystems) return
  const subsystems = model.subsystems

  walkSubsystemRefs(
    subsystems,
    basePath,
    resolving,
    refChain,
    read,
    pointer,
    (mounted, { subName, ref, pointer: subPointer, edge }) => {
      const parsed = mounted.doc
      // A referenced subsystem file holds exactly one top-level component
      // (§4.7). A file with no model leaves the original ref stub in place.
      assertSingleTopLevelSystem(parsed, ref, subPointer)
      const resolved = Object.values(parsed.models ?? {})[0]
      if (resolved !== undefined) {
        liftMounted(
          resolved,
          meta.received(subName),
          edge,
          parsed.index_sets,
          hostIndexSets,
          rootEnv,
          subPointer,
          lifted,
        )
      }
      // The lift sees the leaf's post-rename axes and the host's own registry.
      // Once the edge succeeds, the leaf's axes join the importing document.
      mergeSubsystemIndexSets(registry, mounted, edge, ref, rootEnv)
      if (resolved !== undefined) subsystems[subName] = resolved
      // NOTE: no loader-only branch. In 0.x a referenced file whose sole
      // component was `data_loaders` had its first loader inlined as a
      // subsystem. From 1.0.0 a data source cannot BE a subsystem, so such a
      // file contributes no component and the `{ref}` stub stays put — which
      // the unresolved-ref diagnostic then reports, rather than the reference
      // silently binding to ingest configuration.
    },
    (subsystem, subName, subPointer) =>
      resolveModelRefs(
        subsystem as Model & RefEdge,
        basePath,
        resolving,
        [...refChain, subName],
        registry,
        read,
        subPointer,
        belowComponent(meta, subName),
        rootEnv,
        precision,
        hostIndexSets,
        lifted,
      ),
    meta,
    rootEnv,
    precision,
  )
}

/**
 * Recursively resolve refs in a ReactionSystem's subsystems.
 */
function resolveReactionSystemRefs(
  rs: ReactionSystem | SubsystemRef,
  basePath: string,
  resolving: Set<string>,
  refChain: string[],
  read: SyncRefReader,
  pointer: string,
  meta: MountMeta,
  rootEnv: Readonly<Record<string, number>>,
  precision: string,
  hostIndexSets: EsmFile['index_sets'],
  lifted: ReadonlySet<string>,
): void {
  // A bare `{ ref }` stub (SubsystemRef) carries no subsystems to walk; only a
  // full ReactionSystem does.
  if (!('subsystems' in rs) || !rs.subsystems) return
  const subsystems = rs.subsystems

  walkSubsystemRefs(
    subsystems,
    basePath,
    resolving,
    refChain,
    read,
    pointer,
    ({ doc: parsed }, { subName, ref, pointer: subPointer, edge }) => {
      // esm-spec §4.7 invariant: exactly one top-level system per referenced
      // file — enforced, not assumed. A file with no `reaction_systems` leaves
      // the `{ref}` stub in place.
      assertSingleTopLevelSystem(parsed, ref, subPointer)
      if (parsed.reaction_systems) {
        const firstEntry = Object.entries(parsed.reaction_systems)[0]
        if (firstEntry) {
          const resolvedRs = firstEntry[1]
          liftMounted(
            resolvedRs,
            meta.received(subName),
            edge,
            parsed.index_sets,
            hostIndexSets,
            rootEnv,
            subPointer,
            lifted,
          )
          // Replace the ref subsystem with the resolved content. Its own nested
          // refs are already inlined — `resolveRefDocument` resolved them in
          // the referenced file's own directory, before the fixpoint.
          subsystems[subName] = resolvedRs
        }
      }
    },
    (subsystem, subName, subPointer) =>
      resolveReactionSystemRefs(
        subsystem as ReactionSystem & RefEdge,
        basePath,
        resolving,
        [...refChain, subName],
        read,
        subPointer,
        belowComponent(meta, subName),
        rootEnv,
        precision,
        hostIndexSets,
        lifted,
      ),
    meta,
    rootEnv,
    precision,
  )
}

/**
 * esm-spec §9.7.10 form C: build a throwaway `EsmFile` in which component
 * `mname` has the run's `imports` (raw §9.7.2 entries) appended to its own
 * `operator_imports`, so the ordinary import resolver + §9.6.3
 * fixpoint lower its rewrite-targets under the run-chosen discretization. The
 * persisted `file` is never mutated. This is what lets one test/analysis suite
 * exercise a discretization-agnostic PDE leaf under several schemes with no
 * conflict between runs.
 *
 * The raw base is re-read from `sourcePath` when given (relative import `ref`s
 * resolve against its directory), else re-serialized from `file`; `baseDir`
 * anchors the injected `ref`s. Mirrors the Julia reference
 * `_ephemeral_injected_file` (`EarthSciAST.jl/src/inline_tests.jl`).
 *
 * This binding does not numerically simulate PDEs; the ephemeral build is the
 * structural-lowering half of form C (the leaf's rewrite-target is lowered in
 * this copy only). No solver is implied.
 */
export async function ephemeralInjectedFile(
  file: EsmFile | null,
  sourcePath: string | null,
  mname: string,
  imports: readonly unknown[],
  baseDir: string,
): Promise<EsmFile> {
  let raw: Record<string, unknown>
  if (sourcePath !== null) {
    const fs = await import('node:fs/promises')
    raw = decodeDocument(await fs.readFile(sourcePath, 'utf-8'), sourcePath) as Record<
      string,
      unknown
    >
    // Same wire boundary as the root (docs/content/rfcs/faq-node-rename.md §5.2).
    prepareDocumentOps(raw)
  } else if (file !== null) {
    raw = JSON.parse(toJson(file)) as Record<string, unknown>
  } else {
    // Caller/API precondition (not a document-level §9.6.6 diagnostic), so this
    // stays a plain `Error` rather than a coded `EsmMachineryError`.
    throw new Error('ephemeralInjectedFile: one of `file` or `sourcePath` must be provided')
  }

  let injected = false
  for (const kind of ['models', 'reaction_systems'] as const) {
    const comps = raw[kind]
    if (typeof comps !== 'object' || comps === null || Array.isArray(comps)) continue
    const comp = (comps as Record<string, unknown>)[mname]
    if (typeof comp !== 'object' || comp === null || Array.isArray(comp)) continue
    // Reuse the clone-based append (esm-spec §9.7.10 merge order) so the
    // per-run injection matches forms A/B and never captures `imports` by
    // reference into the built file.
    appendComponentImports(comp as Record<string, unknown>, imports)
    injected = true
    break
  }
  if (!injected) {
    // A §9.7.10 injection target that names no top-level component: a coded
    // diagnostic, consistent with the surrounding `EsmMachineryError`
    // convention (message preserved).
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_INJECT_TARGET_UNKNOWN,
      `component '${mname}' not found for per-run injection (esm-spec §9.7.10)`,
    )
  }

  const f = loadString(JSON.stringify(raw), { basePath: baseDir })
  await resolveSubsystemRefs(f, baseDir)
  return f
}

/**
 * Load content from a ref, dispatching to fetch() for URLs or fs for local paths.
 */
/**
 * The I/O primitive the resolution walk is parameterised over: given a `ref` and
 * the base directory it is relative to, hand back the target document's text.
 *
 * Parameterising the walk (rather than hard-wiring `fs`) is what lets ONE
 * implementation of the §4.7 semantics serve both the synchronous `validate()` /
 * `resolveSubsystemRefsSync()` path and the asynchronous, remote-capable
 * `resolveSubsystemRefs()` path.
 */
export type SyncRefReader = (ref: string, basePath: string) => string

/**
 * Synchronous local-file reader — the default for `resolveSubsystemRefsSync()`.
 *
 * A REMOTE ref is refused here rather than silently ignored: `fetch` cannot be
 * awaited synchronously, so a synchronous caller genuinely cannot resolve one.
 * Refusing it produces the ordinary `unresolved_subsystem_ref` diagnostic (with a
 * message naming the async resolver), which is the honest answer — as opposed to
 * leaving the `{ref}` stub in place and letting the document validate as though
 * the mount had succeeded.
 */
function loadRefSync(ref: string, basePath: string): string {
  // A relative ref inside a URL-loaded document is remote too (esm-spec §4.7).
  if (isRemoteRef(ref) || isRemoteRef(basePath)) {
    throw new RefLoadError(
      ref,
      undefined,
      ERROR_CODES.UNRESOLVED_SUBSYSTEM_REF,
      `Remote ref "${ref}" cannot be resolved synchronously; use the async resolveSubsystemRefs()`,
    )
  }
  try {
    return readFileSyncNode(joinPath(basePath, ref))
  } catch (error) {
    throw new RefLoadError(ref, error instanceof Error ? error : new Error(String(error)))
  }
}

async function loadRef(ref: string, basePath: string): Promise<string> {
  const std = classifyStdRef(ref, basePath)
  if (std !== undefined) {
    try {
      return readStdRef(ref, std)
    } catch (error) {
      throw new RefLoadError(ref, error instanceof Error ? error : new Error(String(error)))
    }
  }
  // esm-spec §4.7 "URL (remote) references": a URL ref, or a relative one
  // inside a URL-loaded document joined onto its URL directory.
  const location = normalizeRef(ref, basePath)
  if (isRemoteRef(location)) {
    return loadRemoteRef(location)
  }
  return loadLocalRef(ref, basePath)
}

/**
 * Load a remote reference via fetch().
 */
async function loadRemoteRef(url: string): Promise<string> {
  try {
    const response = await fetch(url)
    if (!response.ok) {
      throw new Error(`HTTP ${response.status}: ${response.statusText}`)
    }
    return await response.text()
  } catch (error) {
    throw new RefLoadError(url, error instanceof Error ? error : new Error(String(error)))
  }
}

/**
 * Load a local file reference using dynamic fs import.
 * Uses dynamic import so the module can be loaded in browser environments
 * without failing at parse time.
 */
async function loadLocalRef(ref: string, basePath: string): Promise<string> {
  try {
    // Dynamic import of Node.js fs and path modules
    const fs = await import('node:fs/promises')
    const path = await import('node:path')

    const fullPath = path.resolve(basePath, ref)
    return await fs.readFile(fullPath, 'utf-8')
  } catch (error) {
    throw new RefLoadError(ref, error instanceof Error ? error : new Error(String(error)))
  }
}

// `isRemoteRef`, `normalizeRef` (the cycle-detection key), `joinPath`, and
// `canonicalizePath` now come from the shared `./path-utils.js` module — they
// were byte-identical to the `template-imports.ts` copies. The two base-dir
// helpers below stay local: they derive an imported file's own directory for
// recursive resolution, which is not part of the shared path surface.

/**
 * The directory a mounted document's own relative refs (and data-source
 * locations) resolve against: the one place the loader derives it, shared by
 * the prefetch, the edge walk and the forwarding walk (`forwardThroughLeaf`).
 */
function refBaseOf(ref: string, basePath: string): string {
  if (classifyStdRef(ref, basePath) !== undefined) return STDLIB_BASE
  const location = normalizeRef(ref, basePath)
  return isRemoteRef(location) ? getRemoteBase(location) : getLocalBase(ref, basePath)
}

/**
 * Get the base directory of a remote URL for recursive resolution.
 */
function getRemoteBase(url: string): string {
  const lastSlash = url.lastIndexOf('/')
  return lastSlash >= 0 ? url.substring(0, lastSlash) : url
}

/**
 * Get the base directory of a local ref for recursive resolution.
 */
function getLocalBase(ref: string, basePath: string): string {
  const resolved = canonicalizePath(joinPath(basePath, ref))
  const lastSlash = resolved.lastIndexOf('/')
  return lastSlash > 0 ? resolved.substring(0, lastSlash) : '/'
}
