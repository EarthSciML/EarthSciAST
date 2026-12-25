/**
 * Load-time resolution for esm-spec §9.7: template-library files, cross-file
 * `operator_imports`, and load-time `metaparameters`
 * (docs/content/rfcs/template-library-imports.md; esm-libraries-spec §2.1c).
 *
 * Everything here resolves BEFORE the §9.6.3 rewrite fixpoint
 * (`lowerExpressionTemplates`) and before any validator sees the tree.
 * Per document the order is innermost-first (esm-spec §9.7.6):
 *
 *   1. resolve imports (recursively, depth-first post-order, instantiating the
 *      imported subtree with the edge's metaparameter `bindings` at each edge);
 *   2. merge imported `index_sets` into the document registry;
 *   3. close and fold this document's metaparameters (loader-API bindings,
 *      then defaults; `metaparameter_unbound` if still open);
 *   4. §9.7.3 registration-time body composition (`composeTemplateBodies`,
 *      invoked per component from `lowerExpressionTemplates`);
 *   5. the §9.6.3 fixpoint on fully-concrete trees.
 *
 * Round-trip is Option A: `operator_imports`, `metaparameters`, and
 * top-level `operators` do not survive `parse → emit`; the emitted
 * form is the expanded, folded document.
 *
 * All diagnostics are raised as `EsmMachineryError` with the stable
 * §9.6.6 codes so they are machine-checkable across bindings. Mirrors the
 * Julia reference implementation (`EarthSciAST.jl/src/template_imports.jl`).
 *
 * File access is synchronous (imports resolve inside the synchronous
 * the `load*` entry points): under Node the built-in `fs` module is obtained via
 * `process.getBuiltinModule`; other environments must supply a `readFile`
 * hook. Remote (`http(s)://`) template-library refs are not fetchable from a
 * synchronous loader and are rejected as `operator_import_unresolved`.
 */

import {
  EsmMachineryError,
  authoredTemplateNames,
  buildEmittedDocument,
  collectApplyNames,
  composeTemplateBodies,
  deepEqual,
  definitionDefines,
  indexSetDeclEqual,
  lowerExpressionTemplates,
  rejectNegativeIndexSetSizes,
  rejectExpressionTemplatesPreV04,
  templateOpBearing,
  validateTemplates,
} from './lower-expression-templates.js'
import { EnumLoweringError, lowerEnumOpsForFile } from './lower-enums.js'
import {
  JSON_DESCEND,
  canonicalCompact,
  compareUtf8,
  rewriteJson,
  rewriteJsonChildren,
} from './json-rewrite.js'
import { EXPRESSION_NODE_ANNOTATIONS } from './expression.js'
import { isNumericLiteral } from './numeric-literal.js'
import { deepClone, isObject } from './object-utils.js'
import {
  decodeDocument,
  expandRefEnv,
  isRemoteRef,
  normalizeRef,
  readFileSyncNode,
} from './path-utils.js'
import { STDLIB_BASE, classifyStdRef, readStdRef } from './stdlib.js'
import { ERROR_CODES, EsmDiagnosticError } from './errors.js'
import { prepareDocumentOps } from './parse.js'
import { NAME_KEYED_MAP_KEYS, wireOldSpellings } from './old-spellings.js'
import { rejectConstUnitsPreV12 } from './solver.js'

type Json = unknown
type JsonObject = Record<string, unknown>

/**
 * Concrete-type of the argument `validateTemplates` / `composeTemplateBodies`
 * accept (the private `Templates` alias in `lower-expression-templates.ts`).
 * The §9.7 resolver works over `JsonObject` template maps, so it references the
 * callee's real parameter type here rather than casting through `never`.
 */
type TemplatesArg = Parameters<typeof validateTemplates>[0]

/** Origin label for the root document in §9.7 diagnostics. */
const DOCUMENT_ORIGIN = 'document'

/** Schema-error shape accepted from the host's schema validator. */
export interface TemplateSchemaError {
  path: string
  message: string
}

/** Options threaded through §9.7 resolution. */
export interface TemplateResolveOptions {
  /**
   * Loader-API metaparameter bindings for the ROOT document
   * (esm-spec §9.7.6 binding site 4). Already-closed edge bindings win;
   * API bindings beat `default`s.
   */
  metaparameters?: Record<string, number> | undefined
  /**
   * Synchronous file reader for import refs. Defaults to Node's
   * `fs.readFileSync` (via `process.getBuiltinModule`); browser hosts must
   * supply their own.
   */
  readFile?: ((path: string) => string) | undefined
  /**
   * Schema validator applied to each import target (a target failing schema
   * validation is `operator_import_unresolved`, mirroring the Julia
   * reference). Supplied by the `load*` entry points; optional for direct/raw use.
   */
  validateSchema?: ((raw: unknown) => TemplateSchemaError[]) | undefined
  /**
   * Metaparameter names declared by the documents this one MOUNTS (esm-spec
   * §4.7, either mount form, transitively) — see
   * {@link collectMountDeclaredMetaparameters}. Widens the §9.7.6 site-4
   * check: a loader-API binding naming one of these is meaningful even though
   * THIS document does not declare it, because the mount edge forwards it into
   * the leaf's own close.
   */
  mountDeclared?: ReadonlySet<string> | undefined
  /**
   * This call IS a §4.7 mount edge, so index-set sizes this scope cannot close
   * stay symbolic for the MOUNTING document's registry to close (§9.7.6 site
   * 5) instead of being `metaparameter_unbound` here. A root document leaves it
   * unset.
   */
  mountedLeaf?: boolean | undefined
}

const COMPONENT_KINDS = ['models', 'reaction_systems'] as const

/** Shared empty name set, so the widened checks allocate nothing on the root path. */
const EMPTY_NAME_SET: ReadonlySet<string> = new Set<string>()

// A template-library file MUST NOT declare any of these (esm-spec §9.7.1).
const LIBRARY_FORBIDDEN_KEYS = [
  'models',
  'reaction_systems',
  'data_sources',
  'coupling',
  'domain',
] as const

/**
 * Read an INTEGER literal (plain JSON integer or an int-tagged
 * `NumericLiteral` leaf from canonical mode). Returns `undefined` for
 * anything else. Note the JS parser caveat: plain `JSON.parse` narrows
 * integral floats (`2.0` → `2`), so those are indistinguishable from
 * integers here — shared fixtures avoid integral-float literals.
 */
function asInt(v: unknown): number | undefined {
  if (typeof v === 'number' && Number.isInteger(v)) return v
  if (isNumericLiteral(v) && v.kind === 'int') return v.value
  return undefined
}

// ---------------------------------------------------------------------------
// Spec-version gate (esm-spec §9.6.5)
// ---------------------------------------------------------------------------

/**
 * `operator_imports`, top-level `operators`
 * (template-library files), and `metaparameters` arrive at `esm: 0.8.0`;
 * files declaring an earlier version that carry any of them are rejected
 * with `operator_import_version_too_old` (esm-spec §9.6.5). Mirrors
 * `rejectExpressionTemplatesPreV04` for the §9.7 constructs.
 */
export function rejectTemplateImportsPreV08(view: unknown): void {
  if (!isObject(view)) return
  const esm = view.esm
  if (typeof esm !== 'string') return
  const m = /^(\d+)\.(\d+)\.(\d+)$/.exec(esm)
  if (!m) return
  const major = Number(m[1])
  const minor = Number(m[2])
  if (!(major === 0 && minor < 8)) return

  // The gate applies to the esm-2.4.0 names and their old spellings alike
  // (esm-spec §9.6.5).
  const offences: string[] = []
  for (const k of [
    'operators',
    'expression_templates',
    'metaparameters',
    'operator_imports',
    'expression_template_imports',
  ]) {
    if (k in view) offences.push(`/${k}`)
  }
  for (const compKind of COMPONENT_KINDS) {
    const comps = view[compKind]
    if (!isObject(comps)) continue
    for (const [cname, comp] of Object.entries(comps)) {
      if (!isObject(comp)) continue
      for (const k of ['operator_imports', 'expression_template_imports']) {
        if (k in comp) offences.push(`/${compKind}/${cname}/${k}`)
      }
    }
  }
  if (offences.length === 0) return
  throw new EsmMachineryError(
    ERROR_CODES.OPERATOR_IMPORT_VERSION_TOO_OLD,
    `operator_imports / top-level operators / metaparameters (or their old spellings) require esm >= 0.8.0; file declares ${esm}. Offending paths: ${offences.join(', ')}`,
  )
}

/**
 * True when `raw` has the template-library-file FORM (top-level
 * `operators`, esm-spec §9.7.1). Purity (no models / reaction
 * systems / loaders / coupling / domain) is checked separately at import
 * edges.
 */
export function isTemplateLibraryDoc(raw: unknown): boolean {
  return isObject(raw) && 'operators' in raw
}

/**
 * A document carrying top-level `operators` is a template-library
 * file (esm-spec §9.7.1), which MUST NOT declare `models`, `reaction_systems`,
 * `data_sources`, `coupling`, or `domain`. Rewrite rules are component-local
 * (§9.6.3 constraint 4), so beside a component the block is visible to
 * nothing: the document is rejected with `operator_library_illegal_payload`
 * rather than loaded with the templates silently inert. An import target is
 * held to the same rule at the edge, as `operator_import_not_library`.
 */
export function rejectImpureTemplateLibrary(view: unknown): void {
  if (!isObject(view) || !isTemplateLibraryDoc(view)) return
  const present = LIBRARY_FORBIDDEN_KEYS.filter((k) => k in view)
  if (present.length === 0) return
  throw new EsmMachineryError(
    ERROR_CODES.OPERATOR_LIBRARY_ILLEGAL_PAYLOAD,
    `top-level \`operators\` makes this document a template-library file, which MUST NOT declare ${present.map((k) => `\`${k}\``).join(', ')} (esm-spec §9.7.1); templates declared there are visible to no component. Declare them in the component's own \`operators\` block (§9.6.1), or move them to a template-library file and import it with \`operator_imports\` (§9.7.2)`,
  )
}

// ---------------------------------------------------------------------------
// Metaparameters (esm-spec §9.7.6)
// ---------------------------------------------------------------------------

function requireInt(v: unknown, ctx: string): number {
  // `asInt` already rejects booleans (a boolean is not `typeof 'number'`), so
  // no separate `typeof v === 'boolean'` guard is needed here.
  const i = asInt(v)
  if (i === undefined) {
    throw new EsmMachineryError(
      ERROR_CODES.METAPARAMETER_TYPE_ERROR,
      `${ctx}: value ${JSON.stringify(v)} is not an integer (esm-spec §9.7.6)`,
    )
  }
  return i
}

function collectMetaparamDecls(raw: unknown, origin: string): JsonObject {
  const out: JsonObject = {}
  if (!isObject(raw)) return out
  const mp = raw.metaparameters
  if (mp === undefined || mp === null) return out
  if (!isObject(mp)) {
    throw new EsmMachineryError(
      ERROR_CODES.METAPARAMETER_TYPE_ERROR,
      `${origin}: \`metaparameters\` must be an object`,
    )
  }
  for (const [name, v] of Object.entries(mp)) {
    if (!isObject(v)) {
      throw new EsmMachineryError(
        ERROR_CODES.METAPARAMETER_TYPE_ERROR,
        `${origin}: metaparameters.${name} must be an object with \`type: "integer"\``,
      )
    }
    if (String(v.type) !== 'integer') {
      throw new EsmMachineryError(
        ERROR_CODES.METAPARAMETER_TYPE_ERROR,
        `${origin}: metaparameters.${name}: \`type\` must be "integer" (the only kind)`,
      )
    }
    if (v.default !== undefined && v.default !== null) {
      requireInt(v.default, `${origin}: metaparameters.${name} default`)
    }
    out[name] = deepClone(v)
  }
  return out
}

// ---------------------------------------------------------------------------
// Canonical structural-field table
// ---------------------------------------------------------------------------
// The ONE registry of raw-JSON object keys whose VALUES are structural — never
// ordinary expression positions — for the two load-time rewrite passes in this
// module (metaparameter substitution, esm-spec §9.7.6, and the import-edge
// rename walk, esm-spec §9.7.7). The skip/protect sets are DERIVED from it;
// nothing else hand-maintains key membership. Mirrors `_STRUCTURAL_FIELDS` in
// the Julia reference (`EarthSciAST.jl/src/template_imports.jl`) kind for kind.
//
// NEW Expression structural fields MUST be registered here with the right kind,
// or metaparameter substitution / import-edge renaming will rewrite their
// string values as if they were variable references.

// Opaque to metaparameter substitution AND copied verbatim by the rename walk.
// `name` and `where` additionally get a positional rename-walk branch.
const PROTECTED_KEYS = [
  'metadata',
  'params',
  'type',
  'units',
  'kind',
  'description',
  'name',
  'operator_imports',
  'metaparameters',
  'only',
  // `where` match-scoping constraints (esm-spec §9.6.1) carry index-set
  // NAMES, a structural namespace — never expression positions.
  'where',
] as const

// Scalar value NAMES an index set / axis: the rename walk maps it through
// `isetmap`, and it is opaque to metaparameter substitution (an axis name is
// never an integer-valued metaparameter reference). `var` is `integral`'s
// integration variable (esm-spec §4.2), the same kind of axis-naming scalar as
// `wrt`/`dim` (§4.9.1).
const AXIS_KEYS = ['wrt', 'dim', 'var'] as const

// NODE-HEADER fields: they describe the Expression node itself rather than
// parameterizing whatever op it carries — `op` (which operator this node IS),
// `id` (this node's identity) and `expect_cadence` (an assertion about this
// node). None is an expression position (esm-spec §9.7.6), so a metaparameter
// that happens to share a name with an operator — `max`, say — must not rewrite
// `{"op": "max", …}` into `{"op": 3, …}`, which then dies in the typed load with
// a raw "cannot unmarshal number into `op`" instead of a diagnostic. Opaque to
// substitution AND copied verbatim by the rename walk.
// `defines` (esm 2.4.0, esm-spec §9.6.1) names the defined operator a
// definition is a definition of: an operator name, like `op`.
const NODE_HEADER_KEYS = ['op', 'defines', ...EXPRESSION_NODE_ANNOTATIONS] as const

// Closed-registry ids / literal enums PARAMETERIZING the node's op. Like the
// node-header fields these are names rather than values, so they are opaque to
// metaparameter substitution AND copied verbatim by the rename walk; the kind is
// kept distinct because the two answer different questions about a node (what it
// IS vs how its op is parameterized).
const REGISTRY_KEYS = ['reduce', 'semiring', 'fn', 'side', 'attrs', 'members', 'from_faq'] as const

// `integral` bound fields (esm-spec §4.2). Unlike `var` these are full
// Expression positions — a numeric literal, a parameter reference, an AST
// subtree — so they stay variable-reference positions for `varmap`; only a bare
// string naming a RENAMED index set (the cumulative form `"upper": "x"`) is an
// axis occurrence and follows the rename (§9.7.7). The one structural-table kind
// that metaparameter substitution must NOT skip.
const BOUND_KEYS = ['lower', 'upper'] as const

// Loop symbols, references, ids, enums, units and free text: not expression
// positions, but not protected by the rename walk either, so opaque to
// metaparameter substitution ONLY. `of` and `on` keep their dedicated
// rename-walk branches. Mirrors the `:opaque` kind of `_STRUCTURAL_FIELDS` in the
// Julia reference.
const OPAQUE_KEYS = [
  // Loop symbols and bound index names of a `faq` node. `metaparameter_name_conflict`
  // refuses a metaparameter spelled like a loop symbol, so a metaparameter reaches
  // these fields only as an `on` data-column name; they are names wherever they
  // appear, so they are skipped rather than left to that check.
  'on',
  'syms',
  'output_idx',
  'of',
  'handler_id',
  // References to files, components, data sources, data columns and the
  // import-edge rename vocabulary.
  'ref',
  'model',
  'reaction_system',
  'prefix',
  'rename',
  'rebind',
  'index_set_rename',
  'lift_over',
  'url_substitutions',
  'source',
  'file_variable',
  'path',
  // Closed enums.
  'direction',
  'hook',
  'root_find',
  'system_kind',
  'element_type',
  'scale',
  'format',
  'unmapped',
  // Units (unit symbols such as `m`, `s`, `K` are valid identifiers) and free
  // text.
  'default_units',
  'label',
  'location',
  'notes',
  'citation',
  'doi',
  'url',
  '_comment',
] as const

// Keys whose VALUES are never expression positions: metaparameter names are
// substituted as bare variable-reference strings, so structural string fields
// must not be rewritten. Template `params` shadowing is handled separately in
// `substituteMetaparamsDecl`.
//
// All five bindings MUST hold the SAME set here — a divergence is silent until
// a document happens to name a metaparameter after a structural field's value
// (`tests/conformance/expression_templates/metaparam_axis_name_collision`).
// The classification it is derived from lives in
// `tests/metaparameter_substitution/field_classification.json`, and the test
// suite fails when this set or `NAME_KEYED_MAP_KEYS` disagrees with it.
//
// Every structural kind but `bound` and `positional` is in: an expression
// position is the ONLY thing substitution may rewrite, and `bound` is the one
// structural-table entry that IS one. `OPAQUE_KEYS` is in this set but not in
// `RENAME_PROTECTED_KEYS`, so the two are derived separately.
export const META_SUBST_SKIP_KEYS: ReadonlySet<string> = new Set<string>([
  ...PROTECTED_KEYS,
  ...AXIS_KEYS,
  ...NODE_HEADER_KEYS,
  ...REGISTRY_KEYS,
  ...OPAQUE_KEYS,
])

// `NAME_KEYED_MAP_KEYS` (keys whose value is a map keyed by author-chosen names)
// lives in `old-spellings.ts`, which the wire boundary shares.
export { NAME_KEYED_MAP_KEYS }

/**
 * Substitute closed metaparameter names — appearing as bare strings, the
 * variable-reference surface syntax — with their integer values, everywhere
 * except the `META_SUBST_SKIP_KEYS` structural fields (esm-spec §9.7.6:
 * expression-position substitution; no folding here). The entries of a
 * `NAME_KEYED_MAP_KEYS` map are walked without a skip lookup on their names.
 */
export function substituteMetaparams(x: Json, values: Record<string, Json>): Json {
  if (typeof x === 'string') {
    return Object.prototype.hasOwnProperty.call(values, x) ? values[x] : x
  }
  if (Array.isArray(x)) {
    return x.map((v) => substituteMetaparams(v, values))
  }
  if (isObject(x)) {
    const out: JsonObject = {}
    for (const k of Object.keys(x)) {
      out[k] = substituteMetaparamsField(k, x[k], values)
    }
    return out
  }
  return x
}

/**
 * `substituteMetaparams` applied to the value `v` of the object field `k`, for a
 * caller that iterates an object's fields itself: the field is skipped, walked
 * as a name-keyed map, or walked, exactly as inside the recursive walk.
 */
function substituteMetaparamsField(k: string, v: Json, values: Record<string, Json>): Json {
  if (META_SUBST_SKIP_KEYS.has(k)) return deepClone(v)
  if (NAME_KEYED_MAP_KEYS.has(k) && isObject(v)) {
    const out: JsonObject = {}
    for (const name of Object.keys(v)) {
      out[name] = substituteMetaparams(v[name], values)
    }
    return out
  }
  return substituteMetaparams(v, values)
}

/**
 * Metaparameter substitution over one `operators` entry: the
 * template's own `params` shadow like-named metaparameters inside its `body`
 * and `match` (a param is the inner binder; substitution must not capture it).
 */
function substituteMetaparamsDecl(decl: Json, values: Record<string, Json>): Json {
  let shadowed = values
  if (isObject(decl) && Array.isArray(decl.params)) {
    const params = decl.params
    if (params.some((p) => Object.prototype.hasOwnProperty.call(values, String(p)))) {
      shadowed = { ...values }
      for (const p of params) delete shadowed[String(p)]
    }
  }
  return substituteMetaparams(decl, shadowed)
}

const INT64_MIN = -(2n ** 63n)
const INT64_MAX = 2n ** 63n - 1n

function checkedInt64(v: bigint, ctx: string): bigint {
  if (v < INT64_MIN || v > INT64_MAX) {
    throw new EsmMachineryError(
      ERROR_CODES.METAPARAMETER_TYPE_ERROR,
      `${ctx}: 64-bit integer overflow while folding a metaparameter expression`,
    )
  }
  return v
}

/**
 * Fold a metaparameter expression (integer literal, name, or `{op, args}`
 * over `+ - * /`) to a concrete integer with exact 64-bit arithmetic
 * (esm-spec §9.7.6; BigInt-backed, range-checked against Int64). Returns
 * `null` when the expression still contains a bare name (an open
 * metaparameter awaiting a later binding site, or a template-param slot
 * inside a rule body) — the site is left symbolic for a later pass. Throws
 * `metaparameter_type_error` for a non-integer literal, an op outside
 * `+ - * /` over concrete args, inexact division, or 64-bit overflow.
 */
function tryFold(x: Json, ctx: string): bigint | null {
  // `asInt` already rejects booleans, so `i !== undefined` implies a real
  // integer here — no extra `typeof x !== 'boolean'` guard needed.
  const i = asInt(x)
  if (i !== undefined) return BigInt(i)
  if (typeof x === 'string') return null
  if (typeof x === 'number' || isNumericLiteral(x)) {
    throw new EsmMachineryError(
      ERROR_CODES.METAPARAMETER_TYPE_ERROR,
      `${ctx}: non-integer literal ${JSON.stringify(isNumericLiteral(x) ? x.value : x)} in a structural integer site (esm-spec §9.7.6)`,
    )
  }
  if (!isObject(x)) {
    throw new EsmMachineryError(
      ERROR_CODES.METAPARAMETER_TYPE_ERROR,
      `${ctx}: invalid metaparameter expression (expected integer, name, or {op, args})`,
    )
  }
  const opRaw = x.op
  const args = x.args
  if (opRaw === undefined || !Array.isArray(args) || args.length === 0) {
    throw new EsmMachineryError(
      ERROR_CODES.METAPARAMETER_TYPE_ERROR,
      `${ctx}: invalid metaparameter expression (expected {op: +|-|*|/, args: [...]})`,
    )
  }
  const vals = args.map((a) => tryFold(a, ctx))
  if (vals.some((v) => v === null)) return null
  const ivals = vals as bigint[]
  const op = String(opRaw)
  if (!['+', '-', '*', '/'].includes(op)) {
    throw new EsmMachineryError(
      ERROR_CODES.METAPARAMETER_TYPE_ERROR,
      `${ctx}: op '${op}' is not allowed in a metaparameter expression (only + - * /)`,
    )
  }
  let acc = ivals[0]!
  if (op === '-' && ivals.length === 1) {
    return checkedInt64(-acc, ctx)
  }
  for (const v of ivals.slice(1)) {
    if (op === '+') {
      acc = checkedInt64(acc + v, ctx)
    } else if (op === '-') {
      acc = checkedInt64(acc - v, ctx)
    } else if (op === '*') {
      acc = checkedInt64(acc * v, ctx)
    } else {
      if (v === 0n) {
        throw new EsmMachineryError(
          ERROR_CODES.METAPARAMETER_TYPE_ERROR,
          `${ctx}: division by zero`,
        )
      }
      if (acc % v !== 0n) {
        throw new EsmMachineryError(
          ERROR_CODES.METAPARAMETER_TYPE_ERROR,
          `${ctx}: ${acc} / ${v} does not divide exactly (esm-spec §9.7.6)`,
        )
      }
      acc = acc / v
    }
  }
  return acc
}

function collectNames(x: Json, out: string[]): string[] {
  if (typeof x === 'string') {
    out.push(x)
  } else if (Array.isArray(x)) {
    for (const v of x) collectNames(v, out)
  } else if (isObject(x)) {
    for (const k of Object.keys(x)) {
      if (k === 'op') continue
      collectNames(x[k], out)
    }
  }
  return out
}

/**
 * Structural grammar check for a metaparameter expression (esm-spec §9.7.6),
 * independent of whether its names are yet concrete: integer literal, name
 * string, or `{op: +|-|*|/, args: [...non-empty...]}` recursively. Unlike
 * `tryFold` (which defers op-validation until every arg is concrete), this
 * catches an inadmissible op (`%`, missing `args`, float literal) at the
 * binding EDGE even when an arg is still a symbolic importer name.
 */
function validateMetaExpr(x: Json, ctx: string): void {
  // `asInt` already rejects booleans, so no `typeof x !== 'boolean'` guard is
  // needed on the integer-literal accept. The `typeof x === 'boolean'` arm
  // below is NOT dead: it classifies a bare boolean as a non-integer literal
  // (a distinct message) before the generic "expected integer, name, …" path.
  const i = asInt(x)
  if (i !== undefined) return // integer literal
  if (typeof x === 'string') return // metaparameter name
  if (typeof x === 'boolean' || typeof x === 'number' || isNumericLiteral(x)) {
    throw new EsmMachineryError(
      ERROR_CODES.METAPARAMETER_TYPE_ERROR,
      `${ctx}: non-integer literal ${JSON.stringify(isNumericLiteral(x) ? x.value : x)} in a metaparameter expression (esm-spec §9.7.6)`,
    )
  }
  if (!isObject(x)) {
    throw new EsmMachineryError(
      ERROR_CODES.METAPARAMETER_TYPE_ERROR,
      `${ctx}: invalid metaparameter expression (expected integer, name, or {op, args})`,
    )
  }
  const op = x.op
  const args = x.args
  if (
    !(op === '+' || op === '-' || op === '*' || op === '/') ||
    !Array.isArray(args) ||
    args.length === 0
  ) {
    throw new EsmMachineryError(
      ERROR_CODES.METAPARAMETER_TYPE_ERROR,
      `${ctx}: invalid metaparameter expression (expected {op: +|-|*|/, args: [...]})`,
    )
  }
  for (const a of args) validateMetaExpr(a, ctx)
}

/**
 * Validate that `v` is a *metaparameter expression* (esm-spec §9.7.6): an
 * integer literal, a metaparameter-name string, or a `{op: +|-|*|/, args}`
 * tree over the same. Returns `v` unchanged (UNFOLDED) — its free names close
 * at a later binding site. Throws `metaparameter_type_error` on an
 * inadmissible node.
 *
 * This is the relaxed replacement for `requireInt` at the metaparameter
 * *binding* sites (import edge / subsystem edge). Before this, binding values
 * were bare integers; a binding may now derive a child metaparameter from an
 * arithmetic combination of the importer's metaparameters (e.g. `NTGT = NX*NY`),
 * which import renaming (name→name) could not express.
 */
export function requireMetaExpr(v: Json, ctx: string): Json {
  validateMetaExpr(v, ctx)
  return v
}

/**
 * Fold a metaparameter expression to a concrete integer against a CLOSED
 * environment `env` (name → int) — the importing document's metaparameter
 * scope (esm-spec §9.7.6 binding value flow). Substitutes the env names, then
 * folds with the exact-integer `tryFold` arithmetic (`/` must divide exactly;
 * 64-bit overflow is an error). Throws `operator_import_unknown_name` if the
 * expression references a name absent from `env` — the mount-edge typo
 * failure, keeping error locality at the edge that authored the expression.
 */
export function evalMetaExpr(expr: Json, env: Record<string, number>, ctx: string): number {
  const folded = tryFold(substituteMetaparams(expr, env), ctx)
  if (folded === null) {
    const free = [
      ...new Set(
        collectNames(expr, []).filter((n) => !Object.prototype.hasOwnProperty.call(env, n)),
      ),
    ].sort()
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_UNKNOWN_NAME,
      `${ctx}: metaparameter expression references ${
        free.join(', ') || 'a name'
      } not in the importing document's metaparameter scope (esm-spec §9.7.6)`,
    )
  }
  return Number(folded)
}

/**
 * Fold metaparameter expressions in the structural integer sites —
 * `faq` dense `ranges` tuple entries and `makearray` `regions` bound
 * pairs — to concrete integers, in place, wherever they are already closed.
 * Entries still carrying a bare name (a template-param slot, or an open
 * metaparameter in a not-yet-fully-bound library) are left symbolic for a
 * later binding site. Index-set sizes are folded separately by
 * `foldIndexSetSizes`.
 */
function foldStructuralSites(x: Json, ctx: string): void {
  if (Array.isArray(x)) {
    for (const v of x) foldStructuralSites(v, ctx)
    return
  }
  if (!isObject(x)) return
  const op = typeof x.op === 'string' ? x.op : ''
  if (op === 'faq') {
    const ranges = x.ranges
    if (isObject(ranges)) {
      for (const [k, rv] of Object.entries(ranges)) {
        if (!Array.isArray(rv)) continue // {from: ...} index-set refs untouched
        for (let i = 0; i < rv.length; i++) {
          if (asInt(rv[i]) !== undefined) continue
          const f = tryFold(rv[i], `${ctx}: aggregate ranges.${k}`)
          if (f !== null) rv[i] = Number(f)
        }
      }
    }
  } else if (op === 'makearray') {
    const regions = x.regions
    if (Array.isArray(regions)) {
      for (const region of regions) {
        if (!Array.isArray(region)) continue
        for (const bounds of region) {
          if (!Array.isArray(bounds)) continue
          for (let i = 0; i < bounds.length; i++) {
            if (asInt(bounds[i]) !== undefined) continue
            const f = tryFold(bounds[i], `${ctx}: makearray regions bound`)
            if (f !== null) bounds[i] = Number(f)
          }
        }
      }
    }
  }
  for (const k of Object.keys(x)) foldStructuralSites(x[k], ctx)
}

/**
 * How an index-set `size` that still carries a bare name after folding is
 * handled (replaces a boolean-trap `strict` flag):
 *   - `'reject'` — the root document, after its metaparameters closed: a
 *     remaining bare name is `metaparameter_unbound`.
 *   - `'defer'` — a library instantiated at an edge that left some
 *     metaparameters open: open sizes stay symbolic and close at a later
 *     binding site.
 */
type OpenSizePolicy = 'reject' | 'defer'

/** Whether an index-set `size` of the document is not an integer literal. */
function hasOpenIndexSetSize(doc: unknown): boolean {
  if (!isObject(doc) || !isObject(doc.index_sets)) return false
  return Object.values(doc.index_sets).some(
    (decl) => isObject(decl) && decl.size != null && asInt(decl.size) === undefined,
  )
}

/**
 * Fold interval `size` metaparameter expressions in an `index_sets` registry,
 * treating a still-open size per `openPolicy` (see {@link OpenSizePolicy}).
 */
function foldIndexSetSizes(indexSets: JsonObject, ctx: string, openPolicy: OpenSizePolicy): void {
  for (const [name, decl] of Object.entries(indexSets)) {
    if (!isObject(decl)) continue
    const sz = decl.size
    if (sz === undefined || sz === null) continue
    if (asInt(sz) !== undefined) continue
    const f = tryFold(sz, `${ctx}: index_sets.${name}.size`)
    if (f === null) {
      if (openPolicy === 'reject') {
        const names = [...new Set(collectNames(sz, []))]
        throw new EsmMachineryError(
          ERROR_CODES.METAPARAMETER_UNBOUND,
          `${ctx}: index_sets.${name}.size references unbound name(s) ${names.join(', ')} (esm-spec §9.7.6)`,
        )
      }
    } else {
      decl.size = Number(f)
    }
  }
}

// ---------------------------------------------------------------------------
// Import-graph resolution (esm-spec §9.7.2 / §9.7.4 / §9.7.5)
// ---------------------------------------------------------------------------

/**
 * Everything one template-library file exports after resolution in its OWN
 * scope: its effective template sequence (imports depth-first post-order,
 * then own declarations; esm-spec §9.7.4), its instantiated `index_sets`,
 * and its still-open metaparameter declarations (re-exported to the
 * importer, esm-spec §9.7.6 binding site 2). Plain-object key order IS the
 * effective order.
 */
interface TemplateScope {
  templates: JsonObject
  indexSets: JsonObject
  metaparams: JsonObject
}

function newScope(): TemplateScope {
  return { templates: {}, indexSets: {}, metaparams: {} }
}

function mergeNamed(
  dst: JsonObject,
  name: string,
  decl: Json,
  code: (typeof ERROR_CODES)[keyof typeof ERROR_CODES],
  what: string,
  origin: string,
): void {
  if (Object.prototype.hasOwnProperty.call(dst, name)) {
    // Deep-equal redeclaration (a diamond import) dedups at first occurrence;
    // a non-equal collision is a conflict (esm-spec §9.7.4/§9.7.5).
    if (what === 'index set' ? indexSetDeclEqual(dst[name], decl) : deepEqual(dst[name], decl)) {
      return
    }
    throw new EsmMachineryError(
      code,
      `${origin}: ${what} '${name}' collides with a non-deep-equal existing definition (esm-spec §9.7.4/§9.7.5)`,
    )
  }
  dst[name] = decl
}

function mergeScope(dst: TemplateScope, src: TemplateScope, origin: string): void {
  for (const [n, d] of Object.entries(src.templates)) {
    mergeNamed(dst.templates, n, d, ERROR_CODES.OPERATOR_IMPORT_NAME_CONFLICT, 'template', origin)
  }
  for (const [n, d] of Object.entries(src.indexSets)) {
    mergeNamed(
      dst.indexSets,
      n,
      d,
      ERROR_CODES.OPERATOR_IMPORT_INDEX_SET_CONFLICT,
      'index set',
      origin,
    )
  }
  for (const [n, d] of Object.entries(src.metaparams)) {
    mergeNamed(
      dst.metaparams,
      n,
      d,
      ERROR_CODES.OPERATOR_IMPORT_NAME_CONFLICT,
      'metaparameter',
      origin,
    )
  }
}

/**
 * Per-edge metaparameter instantiation (esm-spec §9.7.6 binding site 1):
 * substitute the bound names throughout the exported templates and index sets,
 * then fold the structural sites that are now closed. A bound VALUE is a
 * metaparameter expression (usually an integer literal, but possibly a symbolic
 * `NX*NY` over the importer's still-open metaparameters); the folds leave any
 * site still carrying a free name symbolic for the importer's close.
 */
function instantiateScope(scope: TemplateScope, values: Record<string, Json>, ctx: string): void {
  const newTemplates: JsonObject = {}
  for (const [n, d] of Object.entries(scope.templates)) {
    const nd = substituteMetaparamsDecl(d, values)
    foldStructuralSites(nd, ctx)
    newTemplates[n] = nd
  }
  scope.templates = newTemplates
  const newIndexSets: JsonObject = {}
  for (const [n, d] of Object.entries(scope.indexSets)) {
    newIndexSets[n] = substituteMetaparams(d, values)
  }
  foldIndexSetSizes(newIndexSets, ctx, 'defer')
  scope.indexSets = newIndexSets
}

// ---- path + file access helpers ----
//
// POSIX-path joins, canonicalization, remote-ref detection, the synchronous
// node-fs reader, and the cycle-detection key (`normalizeRef`) now come from
// the shared `./path-utils.js` module (they were byte-identical copies of the
// `ref-loading.ts` helpers). Only `dirName` — used to locate an imported
// file's own directory for recursive resolution — remains local.

function dirName(p: string): string {
  const lastSlash = p.lastIndexOf('/')
  return lastSlash > 0 ? p.substring(0, lastSlash) : '/'
}

function loadImportRaw(
  ref: string,
  baseDir: string,
  origin: string,
  opts: TemplateResolveOptions,
): { raw: unknown; dir: string } {
  // esm-spec §4.7: a standard-library ref reads the bundled lib/ — never a
  // path, never a URL, and never through a caller's `readFile` hook.
  const std = classifyStdRef(ref, baseDir)
  // A relative ref inside a URL-loaded document is a remote ref too (§4.7).
  if (std === undefined && (isRemoteRef(ref) || isRemoteRef(baseDir))) {
    // The synchronous §9.7 resolver cannot fetch over the network (mirrors
    // the Rust binding's remote-ref stance): download the library first and
    // import it by local path.
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_UNRESOLVED,
      `${origin}: failed to load template-library ref '${ref}': remote refs are not fetchable from the synchronous loader; download the file and import it by local path`,
    )
  }
  const path = normalizeRef(ref, baseDir)
  let content: string
  try {
    content = std !== undefined ? readStdRef(ref, std) : (opts.readFile ?? readFileSyncNode)(path)
  } catch (e) {
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_UNRESOLVED,
      `${origin}: template-library file not found or unreadable: ${path} (from ref '${ref}'): ${e instanceof Error ? e.message : String(e)}`,
    )
  }
  let raw: unknown
  try {
    // esm-spec §1.2.1: the format is the file's extension (Markdown, Typst, JSON).
    raw = decodeDocument(content, path)
  } catch (e) {
    // A source document refused for a removed operator keeps its own code.
    if (e instanceof EsmDiagnosticError && e.code === ERROR_CODES.REMOVED_OP) throw e
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_UNRESOLVED,
      `${origin}: template-library ref '${path}' did not parse: ${e instanceof Error ? e.message : String(e)}`,
    )
  }
  // A template library is a document too, and its template BODIES carry
  // expression nodes — same wire boundary as the root
  // (docs/content/rfcs/faq-node-rename.md §5.2).
  prepareDocumentOps(raw)
  return { raw, dir: std !== undefined ? STDLIB_BASE : dirName(path) }
}

// ---------------------------------------------------------------------------
// Import-edge renaming / namespacing + free-name rebinding (esm-spec §9.7.7)
// docs/content/rfcs/template-import-renaming.md
// ---------------------------------------------------------------------------

const APPLY_EXPRESSION_TEMPLATE_OP = 'apply_operator'

const NAME_SEGMENT_RE = /^[A-Za-z_][A-Za-z0-9_]*$/

/**
 * Grammar for a `prefix` and for `rename`/`rebind` TARGETS (esm-spec §9.7.7):
 * one or more `[A-Za-z_][A-Za-z0-9_]*` segments joined by single dots — the
 * §4.6 scoped-reference shape. Keys are never grammar-checked: they must match
 * whatever the target actually exports (or whatever occurs free).
 */
function isValidDottedName(s: string): boolean {
  return s.length > 0 && s.split('.').every((seg) => NAME_SEGMENT_RE.test(seg))
}

/** Parse a `rename`/`rebind` map (name → name), validating targets against the grammar. */
function nameMap(raw: unknown, field: string, where: string): Record<string, string> {
  const out: Record<string, string> = {}
  if (raw === undefined || raw === null) return out
  if (!isObject(raw)) {
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_RENAME_INVALID,
      `${where}: \`${field}\` must be an object mapping names to names (esm-spec §9.7.7)`,
    )
  }
  for (const [k, v] of Object.entries(raw)) {
    if (k.length === 0) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_IMPORT_RENAME_INVALID,
        `${where}: \`${field}\` has an empty key (esm-spec §9.7.7)`,
      )
    }
    if (!(typeof v === 'string' && isValidDottedName(v))) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_IMPORT_RENAME_INVALID,
        `${where}: \`${field}\`.${k} target ${JSON.stringify(v)} is not a valid dotted identifier (segments [A-Za-z_][A-Za-z0-9_]* joined by single dots; esm-spec §9.7.7)`,
      )
    }
    out[k] = v
  }
  return out
}

// Scalar Expression-node fields whose string value names an AXIS / index set
// (rewritten by the index-set rename map, param-shadowed like §9.6.1). `var` is
// `integral`'s integration variable (esm-spec §4.2) — the same kind of
// axis-naming scalar as `wrt`/`dim`, so an imported `integral` rewrite rule
// follows its axis under rename exactly as a `D` rule does.
const RENAME_AXIS_KEYS = new Set<string>(AXIS_KEYS)

// `integral` bound fields (esm-spec §4.2). Unlike `var` these are full
// Expression positions — a numeric literal, a parameter reference, an AST
// subtree — so they stay variable-reference positions for `varmap`; only a bare
// string naming a RENAMED index set (the cumulative form `"upper": "x"`) is an
// axis occurrence and follows the rename (§9.7.7).
const RENAME_BOUND_KEYS = new Set<string>(BOUND_KEYS)

// Object keys whose values are never variable-reference positions for the
// rename walk: the protected, axis, node-header and op-parameterizing registry
// kinds (`_RENAME_PROTECTED_KEYS` in the Julia reference). `from`, `wrt`/`dim`,
// apply-`name`, and `of` are handled positionally in the walk.
const RENAME_PROTECTED_KEYS = new Set<string>([
  ...PROTECTED_KEYS,
  ...AXIS_KEYS,
  ...NODE_HEADER_KEYS,
  ...REGISTRY_KEYS,
])

/**
 * One transitive-substitution pass over an imported declaration (esm-spec
 * §9.7.7): `varmap` (renamed open metaparameters + rebound free names) rewrites
 * bare strings in variable-reference positions; `isetmap` rewrites index-set
 * reference positions (`{"from": …}` values, the `wrt`/`dim`/`var` axis fields,
 * a bare-axis-name `integral` `lower`/`upper` bound, and the `where.*.shape`
 * match-scoping index-set names, in `body` and `match`
 * alike); `tplmap` rewrites `apply_operator.name`. Structural scalar
 * fields (`RENAME_PROTECTED_KEYS`) and bound-index lists (range `of`) are never
 * rewritten. Pure syntactic substitution — no evaluation.
 *
 * `where` is handled positionally (never by the protected-key copy that
 * metaparameter substitution uses, esm-spec §9.7.7): a `where` block is a map
 * `{paramName: {shape: [indexSetName, …]}}`. Rename renames templates, index
 * sets, and metaparameters — NOT template-internal param names — so the
 * constraint KEYS (param names) are copied verbatim while each constraint's
 * `shape` entries are mapped through `isetmap` (an unmapped name stays as
 * spelled). Without this the rule body/registry would use the renamed set while
 * `where` still named the original, and registration would fail with
 * `operator_constraint_unknown_index_set`.
 */
/**
 * Is `v` a join clause's `on` — a list of `[left, right]` key-column pairs
 * (esm-spec §4.9.5)? `on` occurs in exactly one place in the schema, a `join`
 * clause, and its shape is unambiguous, so the key plus this test is a sound
 * positional guard.
 */
function isJoinOnPairs(v: Json): boolean {
  return Array.isArray(v) && v.every((p) => Array.isArray(p) && p.length === 2)
}

/**
 * Rewrite a join clause's `on` key columns under an index-set rename (esm-spec
 * §9.7.7 / §4.7 transitivity list).
 *
 * An `on` name resolves as a LOOP SYMBOL, then the INDEX SET one of the node's
 * ranges draws `{from}`, then a DATA COLUMN (CONFORMANCE_SPEC §5.5.8). Only the
 * middle class is an axis occurrence, and a rename map is keyed by axis name, so
 * an entry follows the rename **iff** it is a key of `isetmap`. Anything else — a
 * loop symbol, a data-column name — goes through `fallback` (the caller's
 * ordinary treatment for a bare string here: the §9.7.7 `varmap` fold, or
 * identity at a mount edge), so this rule only ever ADDS the axis case. The
 * `isetmap` test runs on the name AS SPELLED, before any fallback, so the two
 * maps cannot chain.
 */
function renameJoinOn(
  v: Json,
  isetmap: Record<string, string>,
  fallback: (s: string) => string,
): Json {
  if (!Array.isArray(v)) return v
  return v.map((pair) =>
    Array.isArray(pair)
      ? pair.map((e) =>
          typeof e === 'string'
            ? Object.prototype.hasOwnProperty.call(isetmap, e)
              ? isetmap[e]!
              : fallback(e)
            : e,
        )
      : pair,
  )
}

function renameWalk(
  x: Json,
  varmap: Record<string, string>,
  isetmap: Record<string, string>,
  tplmap: Record<string, string>,
): Json {
  if (typeof x === 'string') {
    return Object.prototype.hasOwnProperty.call(varmap, x) ? varmap[x]! : x
  }
  if (Array.isArray(x)) {
    return x.map((v) => renameWalk(v, varmap, isetmap, tplmap))
  }
  if (isObject(x)) {
    const isApply = x.op === APPLY_EXPRESSION_TEMPLATE_OP
    const out: JsonObject = {}
    for (const k of Object.keys(x)) {
      const v = x[k]
      if (k === 'from' && typeof v === 'string') {
        out[k] = Object.prototype.hasOwnProperty.call(isetmap, v) ? isetmap[v]! : v
      } else if (RENAME_AXIS_KEYS.has(k) && typeof v === 'string') {
        out[k] = Object.prototype.hasOwnProperty.call(isetmap, v) ? isetmap[v]! : v
      } else if (
        RENAME_BOUND_KEYS.has(k) &&
        typeof v === 'string' &&
        Object.prototype.hasOwnProperty.call(isetmap, v)
      ) {
        out[k] = isetmap[v]!
      } else if (k === 'name' && isApply && typeof v === 'string') {
        out[k] = Object.prototype.hasOwnProperty.call(tplmap, v) ? tplmap[v]! : v
      } else if (k === 'where' && isObject(v)) {
        out[k] = renameWhere(v, isetmap)
      } else if (k === 'on' && isJoinOnPairs(v)) {
        // A join clause's key columns (esm-spec §4.9.5). Only an entry that is a
        // KEY of `isetmap` is an axis occurrence; a loop symbol or a data-column
        // name keeps the varmap fold it had before this rule existed.
        out[k] = renameJoinOn(v, isetmap, (e) =>
          Object.prototype.hasOwnProperty.call(varmap, e) ? varmap[e]! : e,
        )
      } else if (NAME_KEYED_MAP_KEYS.has(k) && isObject(v)) {
        // A map keyed by author-chosen names (a `ranges` loop symbol, an
        // apply-node `bindings` param): an entry name is a declared name, not a
        // field, so it is never dispatched on (esm-spec §9.7.6 map-key rule). A
        // `ranges` entry named `dim` still has its `from` renamed.
        const walked: JsonObject = {}
        for (const name of Object.keys(v)) {
          walked[name] = renameWalk(v[name], varmap, isetmap, tplmap)
        }
        out[k] = walked
      } else if (k === 'of' || RENAME_PROTECTED_KEYS.has(k)) {
        out[k] = deepClone(v)
      } else {
        out[k] = renameWalk(v, varmap, isetmap, tplmap)
      }
    }
    return out
  }
  return x
}

/**
 * Rewrite a `where` match-scoping block (esm-spec §9.6.1) under an import-edge
 * index-set rename (esm-spec §9.7.7). Constraint KEYS (param names) are copied
 * verbatim — rename never touches template-internal param names — and each
 * constraint's `shape` entries (index-set names) are mapped through `isetmap`,
 * with any unmapped name left as spelled (the body-reference rule).
 */
function renameWhere(whereBlock: JsonObject, isetmap: Record<string, string>): JsonObject {
  const out: JsonObject = {}
  for (const paramName of Object.keys(whereBlock)) {
    const constraint = whereBlock[paramName]
    if (isObject(constraint)) {
      const renamedConstraint: JsonObject = {}
      for (const constraintKey of Object.keys(constraint)) {
        const constraintVal = constraint[constraintKey]
        if (constraintKey === 'shape' && Array.isArray(constraintVal)) {
          renamedConstraint[constraintKey] = constraintVal.map((e) =>
            typeof e === 'string'
              ? Object.prototype.hasOwnProperty.call(isetmap, e)
                ? isetmap[e]!
                : e
              : deepClone(e),
          )
        } else {
          renamedConstraint[constraintKey] = deepClone(constraintVal)
        }
      }
      out[paramName] = renamedConstraint
    } else {
      out[paramName] = deepClone(constraint)
    }
  }
  return out
}

/**
 * `renameWalk` over one template declaration with the §9.6.1 shadowing rule:
 * the template's own `params` shadow like-named entries of `varmap` and
 * `isetmap` inside its `body`/`match` (a param is the inner binder; renaming
 * must not capture it). `tplmap` is never shadowed — params do not bind
 * template names.
 */
function renameDecl(
  decl: Json,
  varmap: Record<string, string>,
  isetmap: Record<string, string>,
  tplmap: Record<string, string>,
): Json {
  let v2 = varmap
  let i2 = isetmap
  const params = isObject(decl) ? decl.params : undefined
  if (Array.isArray(params) && params.length > 0) {
    const pset = new Set<string>()
    for (const p of params) if (typeof p === 'string') pset.add(p)
    if ([...pset].some((p) => Object.prototype.hasOwnProperty.call(varmap, p))) {
      v2 = {}
      for (const [k, v] of Object.entries(varmap)) if (!pset.has(k)) v2[k] = v
    }
    if ([...pset].some((p) => Object.prototype.hasOwnProperty.call(isetmap, p))) {
      i2 = {}
      for (const [k, v] of Object.entries(isetmap)) if (!pset.has(k)) i2[k] = v
    }
  }
  return renameWalk(decl, v2, i2, tplmap)
}

/**
 * Bound index symbols (loop symbols) of a subtree: the `output_idx` entries and
 * `ranges` keys of every Expression node, at any nesting depth — the binder
 * definition of the `reserved_index_symbol` rule (esm-spec §4.9.1.1), which is
 * not limited to `faq`. Rebinding one
 * would desynchronize the ranges KEYS (object keys, unreachable by value
 * substitution) from their `expr` occurrences, so it is rejected outright; a
 * metaparameter spelled like one is `metaparameter_name_conflict`.
 */
function collectBoundSyms(out: Set<string>, x: Json): Set<string> {
  if (Array.isArray(x)) {
    for (const v of x) collectBoundSyms(out, v)
    return out
  }
  if (!isObject(x)) return out
  if (x.op !== undefined) {
    const oi = x.output_idx
    if (Array.isArray(oi)) {
      for (const e of oi) if (typeof e === 'string') out.add(e)
    }
    const rg = x.ranges
    if (isObject(rg)) {
      for (const k of Object.keys(rg)) out.add(k)
    }
  }
  for (const k of Object.keys(x)) collectBoundSyms(out, x[k])
  return out
}

/**
 * Every bare string in a variable-reference position of a declaration (the
 * positions `varmap` would rewrite), minus the per-template `params` shadow
 * set. Used for the rebind occurs-check and the freshness (collision) guard.
 */
function collectRefNames(out: Set<string>, x: Json, shadowed: Set<string>): Set<string> {
  if (typeof x === 'string') {
    if (!shadowed.has(x)) out.add(x)
    return out
  }
  if (Array.isArray(x)) {
    for (const v of x) collectRefNames(out, v, shadowed)
    return out
  }
  if (isObject(x)) {
    for (const k of Object.keys(x)) {
      if (k === 'from' || RENAME_AXIS_KEYS.has(k) || k === 'of' || RENAME_PROTECTED_KEYS.has(k)) {
        continue
      }
      const v = x[k]
      // `renameWalk`'s name-keyed map rule: an entry name is never pruned.
      if (NAME_KEYED_MAP_KEYS.has(k) && isObject(v)) {
        for (const name of Object.keys(v)) collectRefNames(out, v[name], shadowed)
        continue
      }
      collectRefNames(out, v, shadowed)
    }
    return out
  }
  return out
}

/**
 * Apply one import edge's `prefix` / `rename` / `rebind` (esm-spec §9.7.7) to
 * the target's SURVIVING export scope — templates after `only`, all index sets,
 * and metaparameters still open after this edge's `bindings` — transitively
 * through every occurrence inside the surviving declarations (index-set
 * references in `from`/`wrt`/`dim`/`var` and registry `of` lists, open-metaparameter
 * names in expression positions, keyed-factor and other free names in
 * variable-reference positions and registry `offsets`/`values`,
 * `apply_operator.name` references). Runs after `bindings`
 * instantiation and `only` filtering, before the §9.7.4/§9.7.5 merge, so dedup
 * and conflict detection operate on post-rename names. Pure load-time
 * substitution: determinism, §9.6.3 ordering, and the expansion-depth bound are
 * untouched. Mutates `scope` in place and returns it.
 */
function applyEdgeRenames(
  scope: TemplateScope,
  entry: JsonObject,
  origin: string,
  ref: string,
): TemplateScope {
  const where = `${origin}: import of '${ref}'`
  const { prefix, rename, rebind } = parseEdgeRenameMaps(entry, where)
  if (prefix === null && Object.keys(rename).length === 0 && Object.keys(rebind).length === 0) {
    return scope
  }

  const exported = new Set<string>([
    ...Object.keys(scope.templates),
    ...Object.keys(scope.indexSets),
    ...Object.keys(scope.metaparams),
  ])
  requireRenameKeysExported(rename, exported, where)
  const maps = buildEdgeNameMaps(scope, rename, prefix, where)
  const surviving = collectSurvivingNames(scope)
  requireRebindKeysFree(rebind, exported, surviving, where)
  checkRenameFreshness(maps.metamap, rebind, surviving, where)
  applyRenameToScope(scope, maps, rebind)
  return scope
}

/** The three per-namespace old→new name maps for one import edge. */
interface EdgeNameMaps {
  tplmap: Record<string, string>
  isetmap: Record<string, string>
  metamap: Record<string, string>
}

/** Free / bound / param name inventory over an edge's surviving declarations. */
interface SurvivingNames {
  free: Set<string>
  bound: Set<string>
  paramsAll: Set<string>
}

/**
 * Parse and validate an import edge's `prefix` / `rename` / `rebind` (esm-spec
 * §9.7.7). `rename`/`rebind` targets are grammar-checked by `nameMap`; `prefix`
 * is grammar-checked here. Returns the normalized `prefix` (null when absent).
 */
function parseEdgeRenameMaps(
  entry: JsonObject,
  where: string,
): { prefix: string | null; rename: Record<string, string>; rebind: Record<string, string> } {
  const prefixRaw = entry.prefix
  const rename = nameMap(entry.rename, 'rename', where)
  const rebind = nameMap(entry.rebind, 'rebind', where)
  if (
    prefixRaw !== undefined &&
    prefixRaw !== null &&
    !(typeof prefixRaw === 'string' && isValidDottedName(prefixRaw))
  ) {
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_RENAME_INVALID,
      `${where}: \`prefix\` ${JSON.stringify(prefixRaw)} is not a valid dotted identifier (segments [A-Za-z_][A-Za-z0-9_]* joined by single dots; esm-spec §9.7.7)`,
    )
  }
  const prefix = prefixRaw === undefined || prefixRaw === null ? null : String(prefixRaw)
  return { prefix, rename, rebind }
}

/** Every `rename` key must name a surviving exported name (typo protection). */
function requireRenameKeysExported(
  rename: Record<string, string>,
  exported: Set<string>,
  where: string,
): void {
  for (const k of Object.keys(rename)) {
    if (!exported.has(k)) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_IMPORT_RENAME_UNKNOWN_NAME,
        `${where}: \`rename\` names '${k}', which the target does not export at this edge (the surviving exports are templates after \`only\`, index sets, and metaparameters left open by this edge's \`bindings\`; esm-spec §9.7.7)`,
      )
    }
  }
}

/**
 * Build the per-namespace old→new name maps from `rename` (explicit) and
 * `prefix` (default), then enforce per-namespace final-name uniqueness.
 */
function buildEdgeNameMaps(
  scope: TemplateScope,
  rename: Record<string, string>,
  prefix: string | null,
  where: string,
): EdgeNameMaps {
  const finalName = (n: string): string =>
    Object.prototype.hasOwnProperty.call(rename, n)
      ? rename[n]!
      : prefix === null
        ? n
        : `${prefix}.${n}`
  const buildMap = (names: string[]): Record<string, string> => {
    const m: Record<string, string> = {}
    for (const n of names) m[n] = finalName(n)
    return m
  }
  const maps: EdgeNameMaps = {
    tplmap: buildMap(Object.keys(scope.templates)),
    isetmap: buildMap(Object.keys(scope.indexSets)),
    metamap: buildMap(Object.keys(scope.metaparams)),
  }
  for (const [what, m] of [
    ['template', maps.tplmap],
    ['index set', maps.isetmap],
    ['metaparameter', maps.metamap],
  ] as const) {
    const seen: Record<string, string> = {}
    for (const [o, n] of Object.entries(m)) {
      if (Object.prototype.hasOwnProperty.call(seen, n)) {
        throw new EsmMachineryError(
          ERROR_CODES.OPERATOR_IMPORT_RENAME_COLLISION,
          `${where}: ${what} names '${seen[n]}' and '${o}' both map to '${n}' after renaming (esm-spec §9.7.7)`,
        )
      }
      seen[n] = o
    }
  }
  return maps
}

/** Free / bound / param name inventory over the edge's surviving declarations. */
function collectSurvivingNames(scope: TemplateScope): SurvivingNames {
  const free = new Set<string>()
  const bound = new Set<string>()
  const paramsAll = new Set<string>()
  for (const d of Object.values(scope.templates)) {
    collectBoundSyms(bound, d)
    const shadowed = new Set<string>()
    const params = isObject(d) ? d.params : undefined
    if (Array.isArray(params)) {
      for (const p of params) if (typeof p === 'string') shadowed.add(p)
    }
    for (const p of shadowed) paramsAll.add(p)
    collectRefNames(free, d, shadowed)
  }
  for (const d of Object.values(scope.indexSets)) {
    for (const f of ['offsets', 'values']) {
      const v = isObject(d) ? d[f] : undefined
      if (typeof v === 'string') free.add(v)
    }
  }
  for (const n of Object.keys(scope.metaparams)) free.delete(n) // declared names are not free
  return { free, bound, paramsAll }
}

/** Every `rebind` key must denote a free name (typo protection). */
function requireRebindKeysFree(
  rebind: Record<string, string>,
  exported: Set<string>,
  surviving: SurvivingNames,
  where: string,
): void {
  for (const k of Object.keys(rebind)) {
    if (exported.has(k)) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_IMPORT_REBIND_UNKNOWN_NAME,
        `${where}: \`rebind\` names '${k}', a declared name of the target (template / index set / metaparameter) — \`rebind\` addresses only free names; use \`rename\` for declared names (esm-spec §9.7.7)`,
      )
    }
    if (surviving.bound.has(k)) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_IMPORT_RENAME_INVALID,
        `${where}: \`rebind\` key '${k}' is a bound index symbol (\`output_idx\` / \`ranges\`) of an imported template, not a free name (esm-spec §9.7.7)`,
      )
    }
    if (!surviving.free.has(k)) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_IMPORT_REBIND_UNKNOWN_NAME,
        `${where}: \`rebind\` names '${k}', which does not occur free in the imported declarations (esm-spec §9.7.7)`,
      )
    }
  }
}

/** Freshness guard: a renamed/rebound name must not capture or merge an in-use name. */
function checkRenameFreshness(
  metamap: Record<string, string>,
  rebind: Record<string, string>,
  surviving: SurvivingNames,
  where: string,
): void {
  const taken = new Set<string>()
  for (const f of surviving.free) if (!Object.prototype.hasOwnProperty.call(rebind, f)) taken.add(f)
  for (const b of surviving.bound) taken.add(b)
  for (const p of surviving.paramsAll) taken.add(p)
  const newnames: string[] = []
  for (const [o, n] of Object.entries(metamap)) if (o !== n) newnames.push(n)
  for (const [o, n] of Object.entries(rebind)) if (o !== n) newnames.push(n)
  for (const t of newnames) {
    if (taken.has(t)) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_IMPORT_RENAME_COLLISION,
        `${where}: renamed/rebound name '${t}' collides with a name still in use inside the imported declarations (a remaining free name, a bound index symbol, a template param, or another rename/rebind target; esm-spec §9.7.7)`,
      )
    }
    taken.add(t)
  }
}

/**
 * Apply the edge's rename/rebind as one simultaneous substitution over the
 * scope (identity entries dropped). Mutates `scope` in place.
 */
function applyRenameToScope(
  scope: TemplateScope,
  maps: EdgeNameMaps,
  rebind: Record<string, string>,
): void {
  const { tplmap, isetmap, metamap } = maps
  const varmap: Record<string, string> = {}
  for (const [o, n] of Object.entries(metamap)) if (o !== n) varmap[o] = n
  for (const [o, n] of Object.entries(rebind)) if (o !== n) varmap[o] = n
  const isetChanged: Record<string, string> = {}
  for (const [o, n] of Object.entries(isetmap)) if (o !== n) isetChanged[o] = n
  const tplChanged: Record<string, string> = {}
  for (const [o, n] of Object.entries(tplmap)) if (o !== n) tplChanged[o] = n

  const renamedTemplates: JsonObject = {}
  for (const [n, d] of Object.entries(scope.templates)) {
    let nd = renameDecl(d, varmap, isetChanged, tplChanged)
    // esm 2.4.0 (esm-spec §9.6.12 "Provenance"): the defined operator a
    // definition defines is decided in the library's own scope, so renaming
    // its key on import does not change it.
    if (tplmap[n] !== n && isObject(nd) && nd.defines === undefined) {
      nd = { ...nd, defines: definitionDefines(n, d) }
    }
    renamedTemplates[tplmap[n]!] = nd
  }
  scope.templates = renamedTemplates

  const renamedIndexSets: JsonObject = {}
  for (const [n, d] of Object.entries(scope.indexSets)) {
    const nd = renameWalk(d, varmap, isetChanged, tplChanged) as JsonObject
    const of = isObject(nd) ? nd.of : undefined
    if (Array.isArray(of)) {
      nd.of = of.map((e) =>
        typeof e === 'string'
          ? Object.prototype.hasOwnProperty.call(isetChanged, e)
            ? isetChanged[e]!
            : e
          : e,
      )
    }
    renamedIndexSets[isetmap[n]!] = nd
  }
  scope.indexSets = renamedIndexSets

  const renamedMetaparams: JsonObject = {}
  for (const [n, d] of Object.entries(scope.metaparams)) {
    renamedMetaparams[metamap[n]!] = d
  }
  scope.metaparams = renamedMetaparams
}

/**
 * Resolve ONE `operator_imports` entry (esm-spec §9.7.2): load
 * the target (path-scoped cycle detection over canonical refs, as §4.7),
 * verify library purity, resolve the target recursively in its own scope,
 * instantiate at this edge's `bindings`, apply `only` visibility filtering,
 * then apply the edge's `prefix`/`rename`/`rebind` (esm-spec §9.7.7).
 */
function resolveImportEntry(
  entry: Json,
  baseDir: string,
  stack: string[],
  origin: string,
  opts: TemplateResolveOptions,
): TemplateScope {
  if (!isObject(entry)) {
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_UNRESOLVED,
      `${origin}: operator_imports entries must be objects with a \`ref\` field`,
    )
  }
  const refRaw = entry.ref
  if (typeof refRaw !== 'string' || refRaw.length === 0) {
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_UNRESOLVED,
      `${origin}: operator_imports entry requires a non-empty string \`ref\``,
    )
  }
  // esm-spec §4.7 `${VAR}` expansion, ONCE, where the ref leaves the document —
  // ahead of the cycle key below and ahead of `loadImportRaw`'s remote
  // classification and path join, so the key and the file actually read are
  // derived from the same string.
  const ref = expandRefEnv(refRaw)
  const canonical = normalizeRef(ref, baseDir)
  if (stack.includes(canonical)) {
    const cyc = [...stack.slice(stack.indexOf(canonical)), canonical]
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_CYCLE,
      `${origin}: import-graph cycle detected: ${cyc.join(' -> ')} (esm-spec §9.7.2)`,
    )
  }

  const { raw, dir: targetDir } = loadImportRaw(ref, baseDir, origin, opts)
  // Version gates on the target, judged against the library's own `esm`
  // (esm-spec §9.6.5, §4.7 "Each file is held to its own declared `esm`
  // version"): the template-machinery constructs, and declared `units` on an
  // expression node in a template body (§4.8.5 item 6).
  rejectExpressionTemplatesPreV04(raw)
  rejectTemplateImportsPreV08(raw)
  rejectConstUnitsPreV12(raw)

  // Library purity (esm-spec §9.7.1): the reference mechanisms are disjoint —
  // a component/subsystem file, and a coupling-library file, are not importable
  // as a template library.
  if (isObject(raw) && 'coupling_roles' in raw) {
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_IS_COUPLING_LIBRARY,
      `${origin}: import target '${ref}' is a coupling-library file (has \`coupling_roles\`), not a template library (esm-spec §10.9)`,
    )
  }
  if (!isTemplateLibraryDoc(raw)) {
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_NOT_LIBRARY,
      `${origin}: import target '${ref}' lacks top-level \`operators\` — not a template-library file (esm-spec §9.7.1)`,
    )
  }
  for (const k of LIBRARY_FORBIDDEN_KEYS) {
    if (isObject(raw) && k in raw) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_IMPORT_NOT_LIBRARY,
        `${origin}: import target '${ref}' declares \`${k}\` — not a pure template-library file (esm-spec §9.7.1)`,
      )
    }
  }
  if (opts.validateSchema) {
    const schemaErrors = opts.validateSchema(raw)
    if (schemaErrors.length > 0) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_IMPORT_UNRESOLVED,
        `${origin}: import target '${ref}' failed schema validation: ${schemaErrors[0]!.path}: ${schemaErrors[0]!.message}`,
      )
    }
  }

  stack.push(canonical)
  let scope: TemplateScope
  try {
    scope = processLibrary(raw, targetDir, stack, `${origin} -> ${ref}`, opts)
  } finally {
    stack.pop()
  }

  // Edge metaparameter bindings (esm-spec §9.7.6 binding site 1). A binding
  // VALUE may be a metaparameter expression over the importer's metaparameters
  // (e.g. `NX*NY`); at an import edge the importer's names are not yet closed
  // (innermost-first), so the value is carried SYMBOLICALLY into the child and
  // folds when the importing document closes (§9.7.6 "Binding value flow").
  const values: Record<string, Json> = {}
  const bindingsRaw = entry.bindings
  if (isObject(bindingsRaw)) {
    for (const [name, v] of Object.entries(bindingsRaw)) {
      if (!Object.prototype.hasOwnProperty.call(scope.metaparams, name)) {
        throw new EsmMachineryError(
          ERROR_CODES.OPERATOR_IMPORT_UNKNOWN_NAME,
          `${origin}: import of '${ref}' binds metaparameter '${name}', which the target neither declares nor re-exports (esm-spec §9.7.6)`,
        )
      }
      values[name] = requireMetaExpr(v, `${origin}: import of '${ref}', binding '${name}'`)
    }
  }
  if (Object.keys(values).length > 0) {
    instantiateScope(scope, values, `${origin} -> ${ref}`)
    for (const name of Object.keys(values)) {
      delete scope.metaparams[name]
    }
  }

  // `only` visibility filtering (esm-spec §9.7.2) — after the target's own
  // internal wiring resolved in its own scope.
  const onlyRaw = entry.only
  if (Array.isArray(onlyRaw)) {
    const keep = onlyRaw.map(String)
    for (const n of keep) {
      if (!Object.prototype.hasOwnProperty.call(scope.templates, n)) {
        throw new EsmMachineryError(
          ERROR_CODES.OPERATOR_IMPORT_UNKNOWN_NAME,
          `${origin}: \`only\` names template '${n}', which '${ref}' does not declare (esm-spec §9.7.2)`,
        )
      }
    }
    const keepSet = new Set(keep)
    // esm-spec §9.7.2 / §9.6.4 rule 5 (Option B): `only` filters the importer's
    // EXPLICIT visibility, but the kept templates' bodies may reference other
    // "internal-wiring" templates that resolved in the target's own scope (a BC
    // rule referencing an interior stencil). With bodies no longer inlined
    // (§9.7.3), those referenced templates must be carried along as the
    // transitive reference closure, or the surviving references would dangle.
    // `only` is respected automatically — materialization is by reference closure.
    const closure = new Set<string>()
    const wstack: string[] = []
    for (const n of keep) {
      const d = scope.templates[n]
      wstack.push(...collectApplyNames(isObject(d) ? d.body : undefined, []))
    }
    while (wstack.length > 0) {
      const r = wstack.pop()!
      if (keepSet.has(r) || closure.has(r)) continue
      if (!Object.prototype.hasOwnProperty.call(scope.templates, r)) continue
      closure.add(r)
      const d = scope.templates[r]
      wstack.push(...collectApplyNames(isObject(d) ? d.body : undefined, []))
    }
    const filtered: JsonObject = {}
    for (const [n, d] of Object.entries(scope.templates)) {
      if (keepSet.has(n) || closure.has(n)) filtered[n] = d
    }
    scope.templates = filtered
  }

  // Import-edge renaming / namespacing + free-name rebinding (esm-spec §9.7.7)
  // — after `bindings` instantiation and `only` filtering, before the
  // §9.7.4/§9.7.5 merge, so dedup/conflict checks see post-rename names.
  return applyEdgeRenames(scope, entry, origin, ref)
}

/**
 * Resolve one component's or library's OWN template scope (esm-spec §9.7.4):
 * its `imports` (depth-first post-order) merged first, then its own
 * `operators` validated and appended in declaration order. Shared by
 * `processLibrary` (recursive library files) and the root / per-component
 * blocks of `resolveTemplateMachinery`.
 *
 * `cloneOwn` deep-clones each own decl before it enters the scope; the
 * recursive library path passes `true` because those decls are mutated in place
 * by later folds / body composition, whereas the root and per-component paths
 * operate on an already-cloned document tree and pass `false`.
 */
function buildScope(
  imports: unknown,
  ownTemplatesRaw: unknown,
  baseDir: string,
  stack: string[],
  origin: string,
  opts: TemplateResolveOptions,
  cloneOwn: boolean,
  transformOwn?: (name: string, decl: unknown) => unknown,
): TemplateScope {
  const scope = newScope()
  if (Array.isArray(imports)) {
    for (const entry of imports) {
      const sub = resolveImportEntry(entry, baseDir, stack, origin, opts)
      mergeScope(scope, sub, origin)
    }
  }

  const own: JsonObject = {}
  if (isObject(ownTemplatesRaw)) {
    for (const [n, d] of Object.entries(ownTemplatesRaw)) {
      own[n] = cloneOwn ? deepClone(d) : d
    }
  }
  validateTemplates(own as TemplatesArg, origin)
  if (transformOwn) {
    for (const n of Object.keys(own)) own[n] = transformOwn(n, own[n])
  }
  for (const [n, d] of Object.entries(own)) {
    mergeNamed(scope.templates, n, d, ERROR_CODES.OPERATOR_IMPORT_NAME_CONFLICT, 'template', origin)
  }
  return scope
}

/**
 * Resolve a template-library document in its OWN scope: its imports
 * (depth-first post-order), then its own templates / index sets /
 * metaparameters appended in declaration order (esm-spec §9.7.4), then
 * §9.7.3 body composition — so a BC-layer body reference to an imported
 * interior stencil closes here, before any `only` filtering by a downstream
 * importer.
 */
function processLibrary(
  raw: unknown,
  dir: string,
  stack: string[],
  origin: string,
  opts: TemplateResolveOptions,
): TemplateScope {
  const importsRaw = isObject(raw) ? raw.operator_imports : undefined
  const ownRaw = isObject(raw) ? raw.operators : undefined
  const scope = buildScope(importsRaw, ownRaw, dir, stack, origin, opts, true, (name, decl) =>
    lowerLibraryTemplateEnums(raw, name, decl, origin),
  )

  if (isObject(raw) && isObject(raw.index_sets)) {
    for (const [n, d] of Object.entries(raw.index_sets)) {
      mergeNamed(
        scope.indexSets,
        n,
        deepClone(d),
        ERROR_CODES.OPERATOR_IMPORT_INDEX_SET_CONFLICT,
        'index set',
        origin,
      )
    }
  }

  for (const [n, d] of Object.entries(collectMetaparamDecls(raw, origin))) {
    mergeNamed(
      scope.metaparams,
      n,
      d,
      ERROR_CODES.OPERATOR_IMPORT_NAME_CONFLICT,
      'metaparameter',
      origin,
    )
  }

  // §9.7.3 body composition in the library's own scope (decl objects are
  // mutated in place, so scope.templates sees the closed bodies).
  composeTemplateBodies(scope.templates as TemplatesArg, origin)
  expandLibraryEnumCalls(raw, scope.templates, isObject(ownRaw) ? Object.keys(ownRaw) : [], origin)
  // In the library's own scope, before an importing edge's `bindings`
  // instantiate the templates and consume the names it closes.
  checkMetaparamLoopSymbols(Object.keys(scope.metaparams), origin, [scope.templates])
  return scope
}

/**
 * Resolve the `enum` symbols a template library binds in its OWN calls
 * (esm-spec §9.3, §9.7.5). After {@link lowerLibraryTemplateEnums}, the only
 * `enum` ops left in the library's scope are spelled with a template
 * parameter. A call that binds such a parameter to a symbol is an instance
 * (esm-spec §9.6.4 rule 3: the instance includes the symbols the call binds):
 * the called template's body is lowered against the library's block for that
 * instance, without expanding the call, and the call is re-pointed to the
 * lowered body, registered as `<name>.variant<k>`. The authored template keeps
 * its body: the importer may still call it with a symbol of its own, which
 * resolves at the importer's call site. Instances follow the reference DAG (a
 * call that forwards a bound symbol into another call lowers that one too). An
 * op the lowering leaves spelled with the calling template's own parameter
 * stays open for the importer's binding. Runs after
 * {@link composeTemplateBodies}, so the reference DAG is acyclic. Mirrors the
 * Julia reference `_expand_library_enum_calls!`.
 */
function expandLibraryEnumCalls(
  library: unknown,
  named: JsonObject,
  ownNames: readonly string[],
  origin: string,
): void {
  const bearing = templateOpBearing(named, (op) => op === 'enum')
  const paramsOf = (decl: unknown): string[] =>
    isObject(decl) && Array.isArray(decl.params)
      ? decl.params.filter((p): p is string => typeof p === 'string')
      : []
  // instance key => the lowered body and the instance key of each re-pointed
  // reference in it; bodies are computed children first.
  const insts = new Map<string, { body: Json; refs: Map<object, string> }>()
  const instName = new Map<string, string>()
  // The symbols a reference `n` binds to the parameters of its template, as
  // literals or through `lits` (the enclosing instance's symbols).
  const boundSymbols = (
    n: JsonObject,
    callerParams: Set<string>,
    lits: Map<string, string>,
  ): [string, Map<string, string>] | null => {
    const nm = n.name
    if (typeof nm !== 'string' || bearing[nm] !== true) return null
    const b = n.bindings
    if (!isObject(b)) return null
    const syms = new Map<string, string>()
    for (const [k, v] of Object.entries(b)) {
      if (typeof v !== 'string') continue
      if (callerParams.has(v)) {
        if (lits.has(v)) syms.set(k, lits.get(v)!)
      } else {
        syms.set(k, v)
      }
    }
    if (syms.size === 0) return null
    return [nm, syms]
  }
  const repoint = (
    body: Json,
    callerParams: Set<string>,
    lits: Map<string, string>,
  ): { body: Json; refs: Map<object, string> } => {
    const refs = new Map<object, string>()
    const out = rewriteJson(body, (rw, n) => {
      if (n.op !== 'apply_operator') return JSON_DESCEND
      let nn = rewriteJsonChildren(rw, n, 'name') as JsonObject
      const bs = boundSymbols(n, callerParams, lits)
      if (bs === null) return nn
      const key = instance(bs[0], bs[1])
      if (nn === n) nn = { ...n }
      refs.set(nn, key)
      return nn
    })
    return { body: out, refs }
  }
  const instance = (name: string, syms: Map<string, string>): string => {
    const decl = named[name] as JsonObject
    const params = paramsOf(decl)
    const lits = new Map<string, string>()
    for (const p of params) if (syms.has(p)) lits.set(p, syms.get(p)!)
    const key = `${name}\x1f${canonicalCompact(Object.fromEntries(lits))}`
    if (insts.has(key)) return key
    // The bound symbols, written into the `enum` ops that spell them.
    const subst = rewriteJson(decl.body, (_rw, n) => {
      if (n.op !== 'enum') return JSON_DESCEND
      const args = n.args
      if (!Array.isArray(args)) return n
      const na = args.map((a) => (typeof a === 'string' && lits.has(a) ? lits.get(a)! : a))
      if (na.every((a, i) => a === args[i])) return n
      return { ...n, args: na }
    })
    const openDecl: JsonObject = { params: params.filter((p) => !lits.has(p)), body: subst }
    const lowered = lowerLibraryTemplateBody(library, name, openDecl, subst, origin)
    insts.set(key, repoint(lowered, new Set(params), lits))
    instName.set(key, name)
    return key
  }
  const ownRefs = new Map<string, { body: Json; refs: Map<object, string> }>()
  for (const n of ownNames) {
    const decl = named[n]
    if (!isObject(decl) || !('body' in decl)) continue
    if (!collectApplyNames(decl.body, []).some((r) => bearing[r] === true)) continue
    ownRefs.set(n, repoint(decl.body, new Set(paramsOf(decl)), new Map()))
  }
  if (insts.size === 0) return
  // Name the instances children first: a template after every template its
  // instances' bodies reference; each distinct lowered body of a template is
  // `<name>.variant<k>`, k in the order of the bodies' canonical bytes.
  const final = new Map<string, string>()
  const rename = (body: Json, refs: Map<object, string>): Json =>
    rewriteJson(body, (rw, n) => {
      if (n.op !== 'apply_operator') return JSON_DESCEND
      const nn = rewriteJsonChildren(rw, n, 'name') as JsonObject
      const key = refs.get(n)
      if (key === undefined) return nn
      return { ...nn, name: final.get(key)! }
    })
  const byName = new Map<string, string[]>()
  for (const key of insts.keys()) {
    const t = instName.get(key)!
    if (!byName.has(t)) byName.set(t, [])
    byName.get(t)!.push(key)
  }
  const done = new Set<string>()
  const nameTemplate = (t: string): void => {
    if (done.has(t)) return
    done.add(t)
    for (const key of byName.get(t)!) {
      for (const ck of insts.get(key)!.refs.values()) nameTemplate(instName.get(ck)!)
    }
    const keysT = byName.get(t)!
    const bodies = keysT.map((k) => rename(insts.get(k)!.body, insts.get(k)!.refs))
    const canon = bodies.map((b) => canonicalCompact(b))
    const distinct = [...new Set(canon)].sort(compareUtf8)
    const names = new Map<string, string>()
    distinct.forEach((c, i) => {
      let vn = `${t}.variant${i + 1}`
      while (Object.prototype.hasOwnProperty.call(named, vn)) vn += '_'
      named[vn] = { ...(named[t] as JsonObject), body: bodies[canon.indexOf(c)] }
      names.set(c, vn)
    })
    keysT.forEach((k, i) => final.set(k, names.get(canon[i]!)!))
  }
  for (const t of byName.keys()) nameTemplate(t)
  for (const [n, { body, refs }] of ownRefs) {
    named[n] = { ...(named[n] as JsonObject), body: rename(body, refs) }
  }
}

/**
 * Lower the `enum` ops in one of a template library's OWN template bodies
 * against the library's `enums` block (esm-spec §9.3), before the template
 * reaches an importer whose block is a different one. An op spelled with one
 * of the template's `params` stays open and resolves at the call site.
 */
function lowerLibraryTemplateEnums(
  library: unknown,
  name: string,
  decl: unknown,
  origin: string,
): unknown {
  if (!isObject(decl) || !('body' in decl)) return decl
  return { ...decl, body: lowerLibraryTemplateBody(library, name, decl, decl.body, origin) }
}

/**
 * `body`, a body of the library's template `name` (`decl`), with its `enum` ops
 * lowered against the library's `enums` block. An op spelled with one of
 * `decl`'s `params` stays open.
 */
function lowerLibraryTemplateBody(
  library: unknown,
  name: string,
  decl: Record<string, unknown>,
  body: unknown,
  origin: string,
): unknown {
  const params = Array.isArray(decl.params)
    ? decl.params.filter((p): p is string => typeof p === 'string')
    : []
  try {
    return lowerEnumOpsForFile(library, body, new Set(params))
  } catch (e) {
    if (!(e instanceof EnumLoweringError)) throw e
    throw new EsmMachineryError(
      e.code,
      `${origin}: template '${name}': ${e.message} — an \`enum\` op in a template library resolves against that library's own \`enums\` block (esm-spec §9.3)`,
    )
  }
}

// ---------------------------------------------------------------------------
// Root-document resolution (the load-time entry point)
// ---------------------------------------------------------------------------

/**
 * Options for {@link collectMountDeclaredMetaparameters}: the template
 * resolver's, plus the §4.7 ref loader's own reader for MOUNT refs. `readRef`
 * returns the referenced document's text and the directory its own relative
 * refs resolve against (a URL directory for a URL-loaded document).
 */
export type MountDeclaredOptions = TemplateResolveOptions & {
  readRef?: ((ref: string, basePath: string) => { text: string; base: string }) | undefined
}

function hasImportMachinery(raw: unknown): boolean {
  if (!isObject(raw)) return false
  if ('operators' in raw || 'metaparameters' in raw || 'operator_imports' in raw) {
    return true
  }
  for (const compKind of COMPONENT_KINDS) {
    const comps = raw[compKind]
    if (!isObject(comps)) continue
    for (const comp of Object.values(comps)) {
      if (isObject(comp) && 'operator_imports' in comp) return true
    }
  }
  return false
}

/**
 * The metaparameter names declared by every document `raw` MOUNTS, at either
 * §4.7 mount form, transitively through the mount DAG.
 *
 * A §4.7 mount edge consumes the referenced document's `metaparameters` at the
 * edge (§9.7.6 binding site 3), so those names never reach the mounting
 * document's own declared set — which is why a loader-API binding for one of
 * them used to be refused at a root that had no reason to redeclare it. This
 * walk is what lets the site-4 check (and the §8.9.4 `extent` check) ask "does
 * ANYONE in this assembly declare that name?" instead of "does the root".
 *
 * Reads only each referenced file's top-level `metaparameters` keys. A ref that
 * cannot be read is IGNORED: this walk exists to WIDEN acceptance, and the
 * resolution error belongs to the ref resolver, which reports it with the proper
 * mount pointer. Without `options.readRef`, remote refs are likewise skipped —
 * the plain synchronous file reader cannot fetch them. With it (the §4.7 ref
 * loader passes its own reader), a MOUNT ref is read through the loader, so a
 * remote one and a relative one inside a URL-loaded document are found where
 * the load fetches them, and `readRef` supplies the directory the child's own
 * refs resolve against. Cycles terminate on `seen`.
 *
 * Note this reads the top-level `models.<k>` / `reaction_systems.<k>` `{ref}`
 * mount shape as well as `subsystems.<k>`, even though THIS binding inlines only
 * the latter: the schema admits the form, reading it costs nothing, and it keeps
 * the acceptance set identical across bindings. It adds no mounting logic.
 */
export function collectMountDeclaredMetaparameters(
  raw: unknown,
  basePath: string,
  options: MountDeclaredOptions = {},
  seen: Set<string> = new Set<string>(),
  followImports = false,
): ReadonlySet<string> {
  const out = new Set<string>()
  if (!isObject(raw)) return out

  const visitRef = (refValue: unknown, isMount: boolean): void => {
    if (!isObject(refValue)) return
    const authoredRef = refValue.ref
    if (typeof authoredRef !== 'string') return
    // esm-spec §4.7: expand BEFORE the remote classification and the anchoring
    // join, so a `${VAR}` that supplies an `http(s)://` prefix is classified as
    // the remote ref it expands to (and an unset one stays literal and simply
    // fails the read below, which this widening walk ignores by design).
    const ref = expandRefEnv(authoredRef)
    const std = classifyStdRef(ref, basePath)
    const viaLoader = std === undefined && isMount && options.readRef !== undefined
    if (std === undefined && !viaLoader && (isRemoteRef(ref) || isRemoteRef(basePath))) return
    const path = normalizeRef(ref, basePath)
    if (seen.has(path)) return
    seen.add(path)
    let child: unknown
    let childBase: string
    try {
      if (std !== undefined) {
        child = decodeDocument(readStdRef(ref, std), ref)
        childBase = STDLIB_BASE
      } else if (viaLoader) {
        const got = options.readRef!(ref, basePath)
        child = decodeDocument(got.text, path)
        childBase = got.base
      } else {
        child = decodeDocument((options.readFile ?? readFileSyncNode)(path), path)
        childBase = dirName(path)
      }
    } catch {
      // Ignored by design (see above): the loader's own read of this mount
      // runs before any check this walk widens, and reports the failure there.
      return
    }
    if (!isObject(child)) return
    const decls = child.metaparameters
    if (isObject(decls)) for (const n of Object.keys(decls)) out.add(n)
    for (const n of collectMountDeclaredMetaparameters(
      child,
      childBase,
      options,
      seen,
      followImports,
    )) {
      out.add(n)
    }
  }

  // The §9.7.2 import edges one scope carries, when asked for.
  const visitImports = (holder: Record<string, unknown>): void => {
    if (!followImports) return
    const entries = holder.operator_imports
    if (!Array.isArray(entries)) return
    for (const entry of entries) visitRef(entry, false)
  }

  // A `subsystems` map to any depth: an INLINE entry may itself hold the
  // `{ref}` mount whose leaf declares the name.
  const visitSubsystems = (holder: Record<string, unknown>): void => {
    const subs = holder.subsystems
    if (!isObject(subs)) return
    for (const sub of Object.values(subs)) {
      if (!isObject(sub)) continue
      visitRef(sub, true) // a `subsystems.<k>` {ref}
      visitImports(sub)
      visitSubsystems(sub)
    }
  }

  visitImports(raw) // a DOCUMENT-level `operator_imports`
  for (const compKind of COMPONENT_KINDS) {
    const comps = raw[compKind]
    if (!isObject(comps)) continue
    for (const comp of Object.values(comps)) {
      if (!isObject(comp)) continue
      visitRef(comp, true) // a top-level `models.<k>` / `reaction_systems.<k>` {ref}
      visitImports(comp)
      visitSubsystems(comp)
    }
  }
  return out
}

/**
 * Fold ONE §4.7 mount contribution's interval `size` against the MOUNTING
 * document's already-closed metaparameter environment, before the deep-equal
 * comparison that merges it (esm-spec §4.7 "Index-set merge").
 *
 * This is the step that makes the merge order answerable. A §4.7 mount resolves
 * POST-CLOSE (§9.7.6 site 3: "the mounting document closes its own
 * metaparameters before its refs resolve"), so by the time a contribution
 * arrives the registry side has already folded to integers. Comparing an
 * unfolded contribution against a folded registry entry makes two IDENTICAL
 * declarations collide, which is issue #198; and leaving the contribution
 * unfolded publishes a resolved document whose axis still carries a
 * metaparameter name, which contradicts "the mounted form is fully concrete
 * when it splices in" and §9.7.6 site 5's "closed at some enclosing document's
 * close".
 *
 * A `size` already an integer is returned untouched. A `size` whose free names
 * are NOT all in `env` stays symbolic rather than throwing: the enclosing
 * document is not obliged to be able to close a name the assembly never
 * declared, and leaving it open preserves what loads today.
 */
export function foldMountContribution(decl: unknown, env: Record<string, number>): unknown {
  if (!isObject(decl)) return decl
  const size = decl.size
  if (size === undefined || size === null) return decl
  if (typeof size === 'number' && Number.isInteger(size)) return decl
  try {
    return { ...decl, size: evalMetaExpr(size, env, 'index set size') }
  } catch {
    return decl
  }
}

/**
 * Whether `raw` still carries an unresolved §4.7 mount — a top-level
 * `models.<k>` / `reaction_systems.<k>` `{ref}` or a `subsystems.<k>` `{ref}`.
 */
function documentHasUnresolvedMount(raw: unknown): boolean {
  if (!isObject(raw)) return false
  for (const compKind of COMPONENT_KINDS) {
    const comps = raw[compKind]
    if (!isObject(comps)) continue
    for (const comp of Object.values(comps)) {
      if (!isObject(comp)) continue
      if (comp.ref !== undefined) return true
      const subs = comp.subsystems
      if (isObject(subs) && Object.values(subs).some((s) => isObject(s) && s.ref !== undefined)) {
        return true
      }
    }
  }
  return false
}

/**
 * Whether `raw` declares at least one index set and every interval `size` in
 * the registry is already a concrete integer — the state a document reaches
 * only after its metaparameters have closed and folded. Requiring at least one
 * entry keeps the vacuous case (no `index_sets` at all, where nothing has been
 * folded) on the checked path.
 */
function indexSetsAreFullyFolded(raw: unknown): boolean {
  if (!isObject(raw)) return false
  const isets = raw.index_sets
  if (!isObject(isets) || Object.keys(isets).length === 0) return false
  return Object.values(isets).every((decl) => {
    if (!isObject(decl)) return true
    const size = decl.size
    return size === undefined || (typeof size === 'number' && Number.isInteger(size))
  })
}

/**
 * Whether `raw` is in the shape only a RESOLVED document has: no unresolved
 * §4.7 mount left, and at least one index set with every interval `size`
 * already a concrete integer.
 *
 * `checkDataSourceExtents` is an AUTHORING check and has to stay idempotent. A
 * §4.7 mount CONSUMES the leaf's `metaparameters` (§9.7.6 site 3), so once a
 * document has been resolved, a name only the leaf declared is declared nowhere
 * and the `{ref}` stub the mount walk reads is gone — while the `extent` that
 * named it is still there, having already done its job. A binding that re-loads
 * its own resolved document (Rust does, at build) must not be told that
 * document is invalid. esm-spec §8.9.4 states the exemption normatively, so all
 * five bindings answer the same document the same way.
 */
export function documentIsInResolvedShape(raw: unknown): boolean {
  return !documentHasUnresolvedMount(raw) && indexSetsAreFullyFolded(raw)
}

/**
 * Whether any `data_sources` entry carries an `extent` (§8.9.4).
 *
 * The cheap guard on the mount walk above: the widened site-4 check and the
 * `extent` check are the only two callers, and neither can matter unless the
 * load either carries loader-API bindings or the document declares an `extent`.
 * A document with neither pays no ref reads for this at all.
 */
export function documentDeclaresAnExtent(raw: unknown): boolean {
  if (!isObject(raw)) return false
  const sources = raw.data_sources
  if (!isObject(sources)) return false
  return Object.values(sources).some((s) => isObject(s) && isObject(s.extent))
}

/**
 * esm-spec §8.9.4: every `data_sources.<k>.extent.metaparameter` MUST name a
 * metaparameter this document declares, or one a document it mounts declares.
 *
 * A discovered extent is a §9.7.6 site-4 loader-API binding, and "binding an
 * unknown name is an error" — but that error could only be raised once the
 * source had been SAMPLED, which happens at build. So an `extent` naming a
 * metaparameter nobody declares used to validate clean and fail only when the
 * file was read, with a diagnostic about the loader API rather than about the
 * typo. This is the same condition checked statically, off the document alone,
 * so `validate` refuses it: `operator_import_unknown_name`, the code §9.7.6
 * already gives an unknown name at a binding site.
 *
 * Reachable in full here even though `extent` DISCOVERY is not implemented in
 * this binding: the check is a pure document check and needs no data file.
 */
export function checkDataSourceExtents(
  raw: unknown,
  basePath: string,
  mountDeclared?: ReadonlySet<string>,
  options: TemplateResolveOptions = {},
): void {
  if (!isObject(raw)) return
  const sources = raw.data_sources
  if (!isObject(sources)) return
  if (documentIsInResolvedShape(raw)) return
  const declared = new Set<string>(Object.keys(collectMetaparamDecls(raw, DOCUMENT_ORIGIN)))
  for (const n of mountDeclared ?? collectMountDeclaredMetaparameters(raw, basePath, options)) {
    declared.add(n)
  }
  // Widened LAZILY, only for a name about to be refused: a metaparameter an
  // imported library declares and the edge leaves unbound is RE-EXPORTED into
  // this document's scope (§9.7.6 site 2) and is a perfectly good loader-API
  // binding target — but this check runs on the AUTHORED tree, before the
  // imports resolve, so it has to walk for it. A conforming document pays
  // nothing: the walk runs only on the path that would otherwise throw.
  let reachable: ReadonlySet<string> | undefined
  for (const [key, src] of Object.entries(sources)) {
    if (!isObject(src)) continue
    const extent = src.extent
    if (!isObject(extent)) continue
    const name = extent.metaparameter
    if (typeof name !== 'string' || declared.has(name)) continue
    reachable ??= collectMountDeclaredMetaparameters(
      raw,
      basePath,
      options,
      new Set<string>(),
      true,
    )
    if (reachable.has(name)) continue
    throw new EsmMachineryError(
      ERROR_CODES.OPERATOR_IMPORT_UNKNOWN_NAME,
      `data_sources.${key}.extent binds metaparameter '${name}', which neither this document nor any document it mounts declares (esm-spec §8.9.4, §9.7.6)`,
    )
  }
}

/**
 * Resolve every esm-spec §9.7 construct of the ROOT document `rawData`
 * (relative import refs resolve against `basePath`): imports recursively
 * with per-edge instantiation, `index_sets` merge, metaparameter close
 * (`options.metaparameters` is the loader-API binding site 4;
 * already-closed edge bindings win, then API bindings, then defaults) and
 * fold, expression-position substitution, and — for a root library file —
 * §9.7.3 body composition.
 *
 * Returns an order-preserving plain-object tree ready for
 * `lowerExpressionTemplates` with `operator_imports`,
 * `metaparameters`, and top-level `operators` consumed (Option A
 * round-trip: none survives `parse → emit`), or `null` when the document
 * carries no §9.7 machinery and needs no rewrite.
 */
export function resolveTemplateMachinery(
  rawData: unknown,
  basePath: string,
  options: TemplateResolveOptions = {},
): JsonObject | null {
  // Old spellings (esm-spec §9.6.12) when the caller skipped the wire boundary.
  rawData = wireOldSpellings(rawData)
  const api = readApiBindings(options)
  const mountDeclared = options.mountDeclared ?? EMPTY_NAME_SET

  if (!hasImportMachinery(rawData)) {
    // A binding naming something a MOUNTED document declares is meaningful even
    // here: this document has no §9.7 machinery of its own, and the mount edge
    // forwards the name into the leaf's close. Only a name no document in the
    // assembly declares is the typo this refuses.
    const unknown = Object.keys(api)
      .filter((k) => !mountDeclared.has(k))
      .sort()
    if (unknown.length > 0) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_IMPORT_UNKNOWN_NAME,
        `loader API binds metaparameter(s) ${unknown.join(', ')} which neither this document nor any document it mounts declares (esm-spec §9.7.6)`,
      )
    }
    // A root document has no enclosing scope to close an axis it cannot size, so
    // a `size` naming a metaparameter nothing declares is refused here too
    // (§4.7, §9.7.6). A mounted leaf's stays symbolic for its host to close.
    if (options.mountedLeaf !== true && hasOpenIndexSetSize(rawData)) {
      const root = deepClone(rawData) as JsonObject
      foldIndexSetSizes(root.index_sets as JsonObject, DOCUMENT_ORIGIN, 'reject')
      return root
    }
    return null
  }
  const baseDir = basePath.replace(/\\/g, '/')
  const root = deepClone(rawData) as JsonObject
  const stack: string[] = []

  // esm-spec §9.6.4 rule 5 — Option A expands CALL SITES; it does NOT delete
  // DECLARATIONS. Snapshot the two top-level DECLARATION blocks now, PRISTINE,
  // before the folding phases below mutate them in place: they are reattached
  // verbatim by `finalizeDocument`, so a template-library file round-trips to
  // ITSELF. (Taken here, at the one point the clone is still untouched — a
  // snapshot after folding would preserve the folded form, not the authored one.)
  const declaredTemplates = 'operators' in root ? deepClone(root.operators) : undefined
  const declaredMetaparams = 'metaparameters' in root ? deepClone(root.metaparameters) : undefined

  // Phase 1 — collect this document's metaparameter + index-set registries.
  const docMeta = collectMetaparamDecls(root, DOCUMENT_ORIGIN)
  const docIsets = collectRootIndexSets(root)

  // Phase 2 — root template-library file: its own imports + templates.
  const isLibrary = 'operators' in root
  const topTemplates = isLibrary
    ? resolveRootLibraryScope(root, docIsets, docMeta, baseDir, stack, options)
    : {}

  // Phase 3 — per-component imports (models / reaction systems, esm-spec §9.7.2).
  resolvePerComponentImports(root, docIsets, docMeta, baseDir, stack, options)

  // Phase 4 — close this document's metaparameters (§9.7.6 sites 4-5).
  const values = closeMetaparameters(docMeta, api, mountDeclared)

  // Phase 5 — §9.7.6 name-collision check: no shadowing of visible names.
  checkMetaparamNameCollisions(root, topTemplates, docMeta, docIsets)

  // A library loaded without loader-API bindings is generic: its metaparameters
  // stay open and its index-set sizes stay as authored (§9.7.6). A size that
  // names one is not checked until it folds at a binding site.
  const genericIsets = isLibrary && Object.keys(api).length === 0 ? deepClone(docIsets) : undefined
  if (isLibrary) {
    const env = genericIsets === undefined ? values : {}
    rejectNegativeIndexSetSizes(
      Object.fromEntries(
        Object.entries(docIsets).map(([n, d]) => [n, foldMountContribution(d, env)]),
      ),
    )
  }

  // Phase 6 — expression-position substitution of the closed values.
  const foldedIsets = substituteClosedValues(root, topTemplates, docIsets, values)

  // Phase 7 — fold structural sites on the closed document. `mountedLeaf` says
  // a MOUNTING document's registry will receive these index sets and close them
  // (§4.7 "Index-set merge"), so an axis this scope cannot size stays symbolic
  // instead of being `metaparameter_unbound` here. Without it, whether a mounted
  // leaf accepts an assembler-scoped axis turned on `hasImportMachinery` — a
  // whole-document boolean — so adding an `operator_imports` entry
  // for a library the leaf never calls changed whether the leaf's shape
  // resolved.
  foldClosedDocument(
    root,
    topTemplates,
    foldedIsets,
    options.mountedLeaf === true ? 'defer' : 'reject',
  )

  // Phase 8 — root library compose + expand call sites, preserving declarations.
  return finalizeDocument(
    root,
    topTemplates,
    genericIsets ?? foldedIsets,
    isLibrary,
    declaredTemplates,
    declaredMetaparams,
  )
}

/**
 * Produce the reference-preserving, self-contained emitted document (esm-spec
 * §9.6.4 rule 5, RFC out-of-line-expression-templates §7.5) from a source
 * document `rawSource` (a fixture, or an already-emitted document for the
 * idempotency property; relative import refs resolve against `basePath`). Loads
 * `rawSource` under Option B, then materializes each component's surviving
 * reference closure into its `operators` block, drops consumed
 * imports, and version-stamps `esm: 2.4.0` when any reference or `operators` block
 * remains (§9.6.4 rule 8). `emitEsmString ∘ emitDocument` is a byte-wise fixed
 * point under reload. Mirrors the Julia reference `emit_document`.
 *
 * `rawSource` passes the same wire boundary a load applies
 * ({@link prepareDocumentOps}), on a copy: a removed op is refused, and a
 * deprecated `neg` / `pow` is rewritten with the `deprecated_op` warning, so
 * neither spelling survives into the emitted document (esm-spec §4.2).
 */
export function emitDocument(
  rawSource: unknown,
  basePath: string,
  options: TemplateResolveOptions = {},
): JsonObject {
  rawSource = deepClone(rawSource)
  prepareDocumentOps(rawSource)
  const authored = authoredTemplateNames(rawSource)
  const resolved = resolveTemplateMachinery(rawSource, basePath, options)
  const loaded = lowerExpressionTemplates((resolved ?? rawSource) as object) as JsonObject
  return buildEmittedDocument(loaded, authored)
}

/** Phase 0 — validate + collect the loader-API metaparameter bindings (site 4). */
function readApiBindings(options: TemplateResolveOptions): Record<string, number> {
  const api: Record<string, number> = {}
  for (const [k, v] of Object.entries(options.metaparameters ?? {})) {
    api[k] = requireInt(v, `loader API metaparameter '${k}'`)
  }
  return api
}

/** Phase 1 — snapshot the root document's own top-level `index_sets`. */
function collectRootIndexSets(root: JsonObject): JsonObject {
  const docIsets: JsonObject = {}
  if (isObject(root.index_sets)) {
    for (const [n, d] of Object.entries(root.index_sets)) docIsets[n] = d
  }
  return docIsets
}

/**
 * Phase 2 — resolve a root template-library file's own imports + templates,
 * merging its index sets / metaparameters into the document registries and
 * returning its effective template map.
 */
function resolveRootLibraryScope(
  root: JsonObject,
  docIsets: JsonObject,
  docMeta: JsonObject,
  baseDir: string,
  stack: string[],
  options: TemplateResolveOptions,
): JsonObject {
  const topScope = buildScope(
    root.operator_imports,
    root.operators,
    baseDir,
    stack,
    DOCUMENT_ORIGIN,
    options,
    false,
  )
  for (const [n, d] of Object.entries(topScope.indexSets)) {
    mergeNamed(
      docIsets,
      n,
      d,
      ERROR_CODES.OPERATOR_IMPORT_INDEX_SET_CONFLICT,
      'index set',
      DOCUMENT_ORIGIN,
    )
  }
  for (const [n, d] of Object.entries(topScope.metaparams)) {
    mergeNamed(
      docMeta,
      n,
      d,
      ERROR_CODES.OPERATOR_IMPORT_NAME_CONFLICT,
      'metaparameter',
      DOCUMENT_ORIGIN,
    )
  }
  return topScope.templates
}

/**
 * Phase 3 — resolve each model / reaction-system component's own
 * `operator_imports` (esm-spec §9.7.2), merging index sets and
 * metaparameters into the document registries and replacing the component's
 * import list with its effective template block.
 */
function resolvePerComponentImports(
  root: JsonObject,
  docIsets: JsonObject,
  docMeta: JsonObject,
  baseDir: string,
  stack: string[],
  options: TemplateResolveOptions,
): void {
  for (const compKind of COMPONENT_KINDS) {
    const comps = root[compKind]
    if (!isObject(comps)) continue
    for (const [cname, comp] of Object.entries(comps)) {
      if (!isObject(comp)) continue
      // esm-spec §4.7: a `models.<k>` entry that is a bare `{ ref }` is a MOUNT
      // EDGE, not a component, and its `operator_imports` are a
      // §9.7.10 form-A INJECTION addressed to the leaf the edge mounts — not an
      // import this document resolves in its own scope. Consuming them here
      // (which ended `delete comp.operator_imports`) meant the edge
      // reached the ref resolver with its injection already gone, so a form-A
      // injection at this mount form lowered nothing at all, even with the
      // rewrite-target in the mounted leaf's own equation. The same
      // `ref`-with-no-`variables` discriminator `isTopLevelMountEdge` uses.
      if (typeof comp.ref === 'string' && comp.variables === undefined) continue
      const imports = comp.operator_imports
      if (imports === undefined) continue
      const corigin = `${compKind}.${cname}`
      const cscope = buildScope(imports, comp.operators, baseDir, stack, corigin, options, false)
      for (const [n, d] of Object.entries(cscope.indexSets)) {
        mergeNamed(
          docIsets,
          n,
          d,
          ERROR_CODES.OPERATOR_IMPORT_INDEX_SET_CONFLICT,
          'index set',
          corigin,
        )
      }
      for (const [n, d] of Object.entries(cscope.metaparams)) {
        mergeNamed(
          docMeta,
          n,
          d,
          ERROR_CODES.OPERATOR_IMPORT_NAME_CONFLICT,
          'metaparameter',
          corigin,
        )
      }
      // The effective sequence (imports depth-first post-order, then local
      // declarations) becomes the component's template block; plain-object
      // key order IS the §9.6.3 declaration order.
      comp.operators = cscope.templates
      delete comp.operator_imports
    }
  }
}

/**
 * Phase 4 — close the document's metaparameters (§9.7.6 sites 4-5): loader-API
 * bindings win, then `default`s. Throws `operator_import_unknown_name` for an
 * API binding of an undeclared name, `metaparameter_unbound` if any remains
 * open. Returns the closed name → integer environment.
 *
 * `mountDeclared` is the set of metaparameter names declared by the documents
 * this one MOUNTS (§4.7, either mount form, transitively). A loader-API binding
 * may name one of those: it is meaningful even though this document does not
 * declare it, because the mount edge forwards it into the leaf's own close for
 * the names the leaf declares. Such a name is accepted and CONSUMED here — it
 * closes nothing in this scope, so it is absent from the returned environment.
 * A name in NEITHER set is still a typo and still raises
 * `operator_import_unknown_name`: bindings never invent metaparameters.
 */
function closeMetaparameters(
  docMeta: JsonObject,
  api: Record<string, number>,
  mountDeclared: ReadonlySet<string> = EMPTY_NAME_SET,
): Record<string, number> {
  for (const k of Object.keys(api).sort()) {
    if (!Object.prototype.hasOwnProperty.call(docMeta, k) && !mountDeclared.has(k)) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_IMPORT_UNKNOWN_NAME,
        `loader API binds metaparameter '${k}', which neither this document nor any document it mounts declares (esm-spec §9.7.6)`,
      )
    }
  }
  const values: Record<string, number> = {}
  const openNames: string[] = []
  for (const [name, decl] of Object.entries(docMeta)) {
    if (Object.prototype.hasOwnProperty.call(api, name)) {
      values[name] = api[name]!
    } else {
      const d = isObject(decl) ? decl.default : undefined
      if (d === undefined || d === null) {
        openNames.push(name)
      } else {
        values[name] = asInt(d) as number
      }
    }
  }
  if (openNames.length > 0) {
    throw new EsmMachineryError(
      ERROR_CODES.METAPARAMETER_UNBOUND,
      `metaparameter(s) ${openNames.join(', ')} still open after edge bindings, loader-API bindings, and defaults (esm-spec §9.7.6)`,
    )
  }
  return values
}

/**
 * Reject a metaparameter name that spells a loop symbol (a `ranges` key or
 * `output_idx` entry of an Expression node) anywhere in `trees` (esm-spec
 * §9.7.6). Substitution rewrites every bare string that spells a bound
 * metaparameter, and inside the node that binds it a loop symbol is exactly such
 * a string, so no field rule can tell the two apart.
 */
function checkMetaparamLoopSymbols(names: string[], origin: string, trees: Json[]): void {
  if (names.length === 0) return
  const bound = new Set<string>()
  for (const t of trees) collectBoundSyms(bound, t)
  for (const name of names) {
    if (bound.has(name)) {
      throw new EsmMachineryError(
        ERROR_CODES.METAPARAMETER_NAME_CONFLICT,
        `${origin}: metaparameter '${name}' collides with a loop symbol (a \`ranges\` key or \`output_idx\` entry) (esm-spec §9.7.6)`,
      )
    }
  }
}

/**
 * Phase 5 — reject a metaparameter name that collides with a visible
 * variable / parameter / species / index-set name, or with a loop symbol
 * (esm-spec §9.7.6).
 */
function checkMetaparamNameCollisions(
  root: JsonObject,
  topTemplates: JsonObject,
  docMeta: JsonObject,
  docIsets: JsonObject,
): void {
  if (Object.keys(docMeta).length === 0) return
  const visible = new Set<string>(Object.keys(docIsets))
  for (const compKind of COMPONENT_KINDS) {
    const comps = root[compKind]
    if (!isObject(comps)) continue
    for (const comp of Object.values(comps)) {
      if (!isObject(comp)) continue
      for (const blk of ['variables', 'species', 'parameters']) {
        const b = comp[blk]
        if (!isObject(b)) continue
        for (const vn of Object.keys(b)) visible.add(vn)
      }
    }
  }
  for (const name of Object.keys(docMeta)) {
    if (visible.has(name)) {
      throw new EsmMachineryError(
        ERROR_CODES.METAPARAMETER_NAME_CONFLICT,
        `metaparameter '${name}' collides with a visible variable/parameter/species/index-set name (esm-spec §9.7.6)`,
      )
    }
  }
  // Components carry their imported templates by now; `topTemplates` is a root
  // library's effective top-level sequence, imports included.
  checkMetaparamLoopSymbols(Object.keys(docMeta), 'document', [root, topTemplates])
}

/**
 * Phase 6 — substitute the closed metaparameter `values` into every expression
 * position of the components, top-level templates, and index sets (no folding).
 * Mutates the component / template trees in place; returns the (possibly new)
 * index-set registry. A no-op returning `docIsets` unchanged when nothing closed.
 */
function substituteClosedValues(
  root: JsonObject,
  topTemplates: JsonObject,
  docIsets: JsonObject,
  values: Record<string, number>,
): JsonObject {
  if (Object.keys(values).length === 0) return docIsets
  for (const compKind of COMPONENT_KINDS) {
    const comps = root[compKind]
    if (!isObject(comps)) continue
    for (const comp of Object.values(comps)) {
      if (!isObject(comp)) continue
      for (const k of Object.keys(comp)) {
        if (k === 'operators' && isObject(comp[k])) {
          const tpl = comp[k] as JsonObject
          for (const [tn, td] of Object.entries(tpl)) {
            tpl[tn] = substituteMetaparamsDecl(td, values)
          }
        } else {
          comp[k] = substituteMetaparamsField(k, comp[k], values)
        }
      }
    }
  }
  for (const [tn, td] of Object.entries(topTemplates)) {
    topTemplates[tn] = substituteMetaparamsDecl(td, values)
  }
  const newIsets: JsonObject = {}
  for (const [n, d] of Object.entries(docIsets)) {
    newIsets[n] = substituteMetaparams(d, values)
  }
  return newIsets
}

/**
 * Phase 7 — fold the structural integer sites of the closed document
 * (`faq` ranges, `makearray` regions, index-set `size`s).
 *
 * `openPolicy` says whether this document is the LAST scope that could close a
 * name. At a ROOT document it is, so a remaining open index-set size is
 * `metaparameter_unbound` (`'reject'`). At a §4.7 mount edge it is NOT: the
 * leaf resolves in its own scope, but its `index_sets` then merge into the
 * MOUNTING document's registry (§4.7 "Index-set merge") and close there, so a
 * name the leaf cannot bind stays symbolic and travels up (`'defer'`) rather
 * than failing here. That is §9.7.6 site 5's "a metaparameter an edge leaves
 * unbound … is closed at some enclosing document's close", applied to the axis
 * the name sizes.
 */
function foldClosedDocument(
  root: JsonObject,
  topTemplates: JsonObject,
  docIsets: JsonObject,
  openPolicy: OpenSizePolicy = 'reject',
): void {
  for (const compKind of COMPONENT_KINDS) {
    const comps = root[compKind]
    if (!isObject(comps)) continue
    for (const [cname, comp] of Object.entries(comps)) {
      if (!isObject(comp)) continue
      foldStructuralSites(comp, `${compKind}.${cname}`)
    }
  }
  for (const [tn, td] of Object.entries(topTemplates)) {
    foldStructuralSites(td, `document.operators.${tn}`)
  }
  foldIndexSetSizes(docIsets, DOCUMENT_ORIGIN, openPolicy)
}

/**
 * Phase 8 — compose library bodies (validation), expand the §9.7 CALL SITES, and
 * put the §9.7 DECLARATIONS back exactly as authored.
 *
 * esm-spec §9.6.4 rule 5. This module used to strip every §9.7 construct on the
 * way out, on the theory that Option A means "nothing §9.7 survives parse → emit".
 * That conflated a DECLARATION with a CALL SITE. A top-level `operators`
 * registry and a top-level `metaparameters` block are declarations — peers of
 * `index_sets` — not `apply_operator` invocations. Deleting them meant a
 * pure template-library file emitted as `{esm, metadata, index_sets}`: a document
 * carrying NONE of the five top-level payload keys, which the schema's top-level
 * `anyOf` rejects. With §9.6.4 rule 4 (schema validation runs on the post-expansion
 * form) that made a conforming library file UNREPRESENTABLE — legal on disk, illegal
 * the instant it was loaded and re-emitted. A document kind that cannot round-trip to
 * itself is not a document kind.
 *
 * So: `operator_imports` is a call site and IS expanded away; the
 * registry and `metaparameters` are declarations and are restored VERBATIM from the
 * pre-fold snapshots. The caller gives the index-set registry: folded, or as
 * authored when the load is generic.
 */
function finalizeDocument(
  root: JsonObject,
  topTemplates: JsonObject,
  docIsets: JsonObject,
  isLibrary: boolean,
  declaredTemplates: unknown,
  declaredMetaparams: unknown,
): JsonObject {
  if (isLibrary) {
    // Composition here is a VALIDATION pass over the working copy; its folded
    // output is deliberately not what we emit.
    composeTemplateBodies(topTemplates as TemplatesArg, DOCUMENT_ORIGIN)
  }

  // CALL SITE — Option A expands it, so it does not survive.
  delete root.operator_imports

  // DECLARATIONS — restored exactly as authored (§9.6.4 rule 5).
  if (declaredTemplates !== undefined) {
    root.operators = declaredTemplates as JsonObject
  } else {
    delete root.operators
  }
  if (declaredMetaparams !== undefined) {
    root.metaparameters = declaredMetaparams as JsonObject
  } else {
    delete root.metaparameters
  }

  if (Object.keys(docIsets).length > 0) root.index_sets = docIsets
  return root
}

// ===================================================================
// Scope-directed template injection (esm-spec §9.7.10)
// ===================================================================
//
// A consuming surface — a §4.7 subsystem-ref edge (form A), a §10 coupling
// entry (form B), or a §6.6/§6.7 test/analysis (form C) — may register imports
// into a TARGET component's own scope without editing the leaf. Forms A/B are
// applied here, at the raw-data level, BEFORE `resolveTemplateMachinery`: each
// widens the target component's `operator_imports` in the §9.7.10
// merge order (the target's own imports first, then the subsystem-ref edge,
// then coupling entries in `coupling`-array order), so the ordinary import
// resolver + §9.6.3 fixpoint lower the target's rewrite-targets with no engine
// change. Form C is applied by the PDE test runner in a per-test ephemeral
// build (`ephemeralInjectedFile` in `ref-loading.ts`). Mirrors the Julia
// reference (`EarthSciAST.jl/src/template_imports.jl`).

/**
 * True iff a scope-directed injection (esm-spec §9.7.10) must be applied to
 * `raw` before template resolution: a non-empty subsystem-ref edge list
 * `injected` (form A), or any `coupling` entry carrying an
 * `operator_imports` map (form B).
 */
function hasScopeInjection(raw: unknown, injected: readonly unknown[]): boolean {
  if (injected.length > 0) return true
  if (!isObject(raw)) return false
  const coupling = raw.coupling
  if (!Array.isArray(coupling)) return false
  for (const entry of coupling) {
    if (isObject(entry) && 'operator_imports' in entry) return true
  }
  return false
}

/**
 * Append raw §9.7.2 import entries to a component's own
 * `operator_imports` (esm-spec §9.7.10 merge order: the target's
 * own imports first, then the injected list). Each appended entry is
 * DEEP-CLONED so the caller's `imports` array is never captured by reference
 * into the mutated component. `comp` is mutated in place.
 *
 * Exported so `ref-loading.ts` (subsystem-ref form A / per-run form C) reuses
 * the same clone-based append instead of pushing entries by reference.
 */
export function appendComponentImports(comp: JsonObject, imports: readonly unknown[]): void {
  const existing = comp.operator_imports
  const base: unknown[] = Array.isArray(existing) ? [...existing] : []
  for (const e of imports) base.push(deepClone(e))
  comp.operator_imports = base
}

/**
 * esm-spec §9.7.10 form A: append the subsystem-ref edge's injected §9.7.2
 * import entries to the single top-level component's own
 * `operator_imports`, so the referenced document is lowered under
 * the assembler-chosen discretization. A referenced subsystem file holds
 * exactly one top-level model or reaction system (§4.7), the implicit target;
 * a loader-only referenced file has no expression positions, so the injection
 * finds no home and the mount fails cleanly downstream.
 */
function applySubsystemRefInjection(root: JsonObject, injected: readonly unknown[]): void {
  if (injected.length === 0) return
  for (const compKind of COMPONENT_KINDS) {
    const comps = root[compKind]
    if (!isObject(comps)) continue
    const names = Object.keys(comps)
    if (names.length === 0) continue
    const comp = comps[names[0]!]
    if (!isObject(comp)) continue
    appendComponentImports(comp, injected)
    return
  }
}

/**
 * Add the owning-system segment of every scoped reference (a string of the
 * form "System.var") in `x` to `out`. Used for `event` entries whose system
 * references are spread across conditions / affects.
 */
function collectScopedOwners(out: Set<string>, x: unknown): void {
  if (typeof x === 'string') {
    if (x.includes('.')) out.add(x.split('.')[0]!)
  } else if (Array.isArray(x)) {
    for (const v of x) collectScopedOwners(out, v)
  } else if (isObject(x)) {
    for (const v of Object.values(x)) collectScopedOwners(out, v)
  }
}

/**
 * Collect, for one coupling entry, the set of system names it references
 * (esm-spec §10.8): `operator_compose`/`couple` → `systems`; `variable_map` →
 * the owning systems of `from`/`to`; `event` → owning systems of any scoped
 * reference in the entry. A `callback` references none.
 */
function couplingReferencedSystems(entry: JsonObject): Set<string> {
  const out = new Set<string>()
  const ctype = typeof entry.type === 'string' ? entry.type : ''
  if (ctype === 'operator_compose' || ctype === 'couple') {
    const sys = entry.systems
    if (Array.isArray(sys)) {
      for (const s of sys) {
        const str = String(s)
        out.add(str)
        out.add(str.split('.')[0]!)
      }
    }
  } else if (ctype === 'variable_map') {
    for (const k of ['from', 'to'] as const) {
      const v = entry[k]
      if (v === undefined || v === null) continue
      out.add(String(v).split('.')[0]!)
    }
  } else if (ctype === 'event') {
    collectScopedOwners(out, entry)
  }
  return out
}

/**
 * esm-spec §9.7.10 form B / §10.8: for each `coupling` entry carrying an
 * `operator_imports` map `{ <target>: [imports...] }`, resolve
 * each target key to a top-level system and append its imports to that
 * system's own `operator_imports` (merge order §9.7.10). The map
 * is consumed here (deleted from the entry) so form B does not survive
 * `parse → emit`.
 *
 * Diagnostics (esm-spec §9.6.6): a key naming no system the entry references
 * is `operator_inject_target_unknown`; a key resolving to a data loader is
 * `operator_inject_target_not_component`; a key resolving to neither model,
 * reaction system, nor loader is `operator_inject_target_not_component`. Only
 * top-level system targets are resolved by this binding — a nested
 * `Parent.Child` key is out of scope (RFC §8.3) → `..._not_component`.
 */
function applyCouplingInjections(root: JsonObject): void {
  const coupling = root.coupling
  if (!Array.isArray(coupling)) return
  const models = root.models
  const rsystems = root.reaction_systems
  const hasKey = (d: unknown, k: string): boolean =>
    isObject(d) && Object.prototype.hasOwnProperty.call(d, k)
  for (const entry of coupling) {
    if (!isObject(entry)) continue
    const inj = entry.operator_imports
    if (inj === undefined || inj === null) continue
    if (!isObject(inj)) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_INJECT_TARGET_NOT_COMPONENT,
        'coupling entry `operator_imports` must be a map from a target system name to a list of imports (esm-spec §9.7.10 / §10.8)',
      )
    }
    const referenced = couplingReferencedSystems(entry)
    for (const [tname, imports] of Object.entries(inj)) {
      if (!referenced.has(tname)) {
        throw new EsmMachineryError(
          ERROR_CODES.OPERATOR_INJECT_TARGET_UNKNOWN,
          `coupling entry \`operator_imports\` key '${tname}' names no system referenced by that entry (esm-spec §9.7.10 / §10.8). The entry references: ${
            referenced.size === 0 ? '(none)' : [...referenced].sort().join(', ')
          }.`,
        )
      }
      let comp: unknown
      if (hasKey(models, tname)) {
        comp = (models as JsonObject)[tname]
      } else if (hasKey(rsystems, tname)) {
        comp = (rsystems as JsonObject)[tname]
      } else {
        throw new EsmMachineryError(
          ERROR_CODES.OPERATOR_INJECT_TARGET_NOT_COMPONENT,
          `coupling entry \`operator_imports\` key '${tname}' resolves to neither a top-level model nor a reaction system (esm-spec §9.7.10). Nested \`Parent.Child\` targets are out of scope.`,
        )
      }
      if (!isObject(comp)) {
        throw new EsmMachineryError(
          ERROR_CODES.OPERATOR_INJECT_TARGET_NOT_COMPONENT,
          `coupling entry \`operator_imports\` key '${tname}' does not name a component object (esm-spec §9.7.10).`,
        )
      }
      if (!Array.isArray(imports)) {
        throw new EsmMachineryError(
          ERROR_CODES.OPERATOR_IMPORT_NOT_LIBRARY,
          `coupling entry \`operator_imports\` value for '${tname}' must be a list of §9.7.2 import entries (esm-spec §9.7.10 / §10.8).`,
        )
      }
      appendComponentImports(comp, imports)
    }
    delete entry.operator_imports
  }
}

/**
 * esm-spec §9.7.10 forms A + B: if `raw` needs a scope-directed injection (a
 * non-empty subsystem-ref edge list `injected`, or a coupling entry carrying
 * an injection map), return a fresh plain-object tree with the injected
 * imports folded into the target components' own `operator_imports`,
 * ready for `resolveTemplateMachinery`. Returns `null` when no injection
 * applies, so the caller keeps its original fast path.
 */
export function applyScopeInjections(
  raw: unknown,
  injected: readonly unknown[] = [],
): JsonObject | null {
  if (!hasScopeInjection(raw, injected)) return null
  const root = deepClone(raw) as JsonObject
  applySubsystemRefInjection(root, injected)
  applyCouplingInjections(root)
  return root
}

// ---------------------------------------------------------------------------
// Mount-edge index-set renaming (esm-spec §4.7 "Mount-edge index-set renaming")
// ---------------------------------------------------------------------------

/**
 * One index-set substitution pass, IN PLACE, over a fully resolved mounted
 * document (esm-spec §4.7 "Mount-edge index-set renaming", transitivity list).
 *
 * Deliberately NOT `renameWalk`: that walk is written for template and
 * index-set DECLARATIONS, where `from` only ever occurs as a range reference
 * and every bare string is a variable-reference position. A mount carries a
 * whole component, where `from` also names a data source
 * (`Parameter.update.from`), a coupling endpoint (`variable_map.from`) and a
 * connector endpoint, and where `shape` lists, `Assertion.coords` keys and
 * `DataSourceSelectAxis.gated_by` name axes no declaration walk ever sees. So
 * this walk touches ONLY positions that are index-set names BY POSITION and
 * never rewrites a bare string on its own account — a name it does not
 * recognise is left exactly as spelled.
 *
 * `m` is a null-prototype map, which is what makes its `in` tests own-key tests.
 */
function mountRenameWalk(x: unknown, m: Record<string, string>): void {
  if (Array.isArray(x)) {
    for (const e of x) mountRenameWalk(e, m)
    return
  }
  if (!isObject(x)) return
  const obj = x as Record<string, unknown>

  // An ExpressionNode is identified by its `op`; only there are wrt/dim/var,
  // the `integral` bounds and `ranges` axis positions (esm-spec §4.2 / §4.3.1).
  const isNode = typeof obj.op === 'string'
  if (isNode) {
    for (const k of [...RENAME_AXIS_KEYS, ...RENAME_BOUND_KEYS]) {
      const v = obj[k]
      if (typeof v === 'string' && v in m) obj[k] = m[v]
    }
    const ranges = obj.ranges
    if (isObject(ranges)) {
      for (const rv of Object.values(ranges as Record<string, unknown>)) {
        // `{"from": <index set>}`; a range's own `of` is a list of BOUND
        // SYMBOLS, never index-set names.
        if (!isObject(rv)) continue
        const ro = rv as Record<string, unknown>
        if (typeof ro.from === 'string' && ro.from in m) ro.from = m[ro.from]
      }
    }
    // `join.<i>.on` key columns (§4.9.5): an entry follows the rename iff it
    // names a renamed index set; a loop symbol or a data-column name is left as
    // spelled. A clause's `syms` are bound symbols, never axes.
    if (Array.isArray(obj.join)) {
      for (const c of obj.join as unknown[]) {
        if (!isObject(c)) continue
        const clause = c as Record<string, unknown>
        if (!isJoinOnPairs(clause.on as Json)) continue
        clause.on = renameJoinOn(clause.on as Json, m, (e) => e)
      }
    }
  } else if (Array.isArray(obj.shape)) {
    // ModelVariable/Parameter `shape` and a `where` constraint's `shape` are
    // ordered index-set names; an ExpressionNode `shape` (reshape's target
    // extents) is integers, so the `isNode` guard plus the string test cover
    // both.
    obj.shape = (obj.shape as unknown[]).map((e) => (typeof e === 'string' && e in m ? m[e] : e))
  }

  // `DataSourceSelectAxis.gated_by` names a `kind: "derived"` set.
  if (typeof obj.gated_by === 'string' && obj.gated_by in m) obj.gated_by = m[obj.gated_by]

  // `Assertion.coords` KEYS are spatial index-set names (esm-spec §6.6.5).
  const coords = obj.coords
  if (isObject(coords)) {
    const centries = Object.entries(coords as Record<string, unknown>)
    if (centries.some(([k]) => k in m)) {
      obj.coords = Object.fromEntries(centries.map(([k, v]) => [k in m ? m[k] : k, v]))
    }
  }

  for (const v of Object.values(obj)) mountRenameWalk(v, m)
}

/**
 * The mount edge that can rename an axis a document holds only through a mount
 * nested inside it (esm-spec §4.7 "Renaming is per edge"): the `file` carrying
 * the edge, the edge's `ref`, and `key`, the axis's name in the document the
 * edge mounts.
 */
export interface NestedAxisEdge {
  file: string
  ref: string
  key: string
}

/** Where to rename `axis`, and how, for a diagnostic about an outer edge. */
export function renameAdvice(edges: NestedAxisEdge[], axis: string, to: string): string {
  const prefix = edges.length > 1 ? 'Rename all contributing edges together.\n' : ''
  return (
    prefix +
    edges
      .map(
        (edge) =>
          `Index set '${axis}' reaches the mounted document only through a mount nested inside it, so rename it at that nested mount's edge, in ${edge.file}, not at the outer edge: ${renameExample(edge.ref, edge.key, to)}.`,
      )
      .join('\n')
  )
}

/** A mount edge renaming one axis, as a diagnostic shows it. */
export function renameExample(ref: string, key: string, to: string): string {
  return `{"ref": ${JSON.stringify(ref)}, "index_set_rename": {${JSON.stringify(key)}: ${JSON.stringify(to)}}}`
}

/**
 * Apply a mount edge's `index_set_rename` to a FULLY RESOLVED mounted document,
 * in place (esm-spec §4.7 "Mount-edge index-set renaming").
 *
 * Runs at pipeline step 2: after the referenced document has resolved as a
 * complete document (its own imports, this edge's `bindings` and §9.7.10
 * injection, its metaparameter close and the §9.6.3 fixpoint) and BEFORE its
 * `index_sets` merge into the mounting registry — so the map's KEYS speak the
 * mounted document's own post-resolution vocabulary, exactly as §9.7.7's
 * `rename` speaks the import target's export vocabulary.
 *
 * An absent, null or empty map is the identity and leaves `doc` untouched,
 * which is what makes the field purely additive.
 */
export function applyMountIndexSetRename(
  doc: unknown,
  renameRaw: unknown,
  where: string,
  nestedAxes: ReadonlyMap<string, NestedAxisEdge[]> = new Map(),
): void {
  if (renameRaw === undefined || renameRaw === null || !isObject(doc)) return
  const requested = nameMap(renameRaw, 'index_set_rename', where)

  const root = doc as Record<string, unknown>
  const isets = isObject(root.index_sets) ? (root.index_sets as Record<string, unknown>) : {}
  // `nestedAxes` holds the index sets that reached `index_sets` only
  // through a mount NESTED INSIDE the referenced document. esm-spec §4.7
  // scopes this edge to "what THIS referenced document declares and imports",
  // so they are held out of the edge's vocabulary and naming one is
  // `subsystem_index_set_rename_unknown_name`. A name the leaf ALSO declares
  // itself is NOT in the set and is renamed normally — the §4.7 merge already
  // made the two one axis, so the rename carries through the nested component
  // and the registry ends with one entry under the new name, not two.
  const declared = Object.keys(isets).filter((n) => !nestedAxes.has(n))

  // Renames never invent names (esm-spec §4.7, mirroring §9.7.7).
  for (const [key, to] of Object.entries(requested)) {
    const nested = nestedAxes.get(key)
    if (!Object.prototype.hasOwnProperty.call(isets, key) || nested) {
      throw new EsmMachineryError(
        ERROR_CODES.SUBSYSTEM_INDEX_SET_RENAME_UNKNOWN_NAME,
        `${where}: \`index_set_rename\` names index set '${key}', which the resolved mounted document does not declare (it declares: ${declared.length > 0 ? declared.join(', ') : 'none'}). Keys speak the MOUNTED document's own post-resolution vocabulary (esm-spec §4.7 "Mount-edge index-set renaming")${nested ? `. ${renameAdvice(nested, key, to)}` : ''}`,
      )
    }
  }

  // Identity entries are no-ops; everything else must land on a distinct name.
  // A null-prototype map, so the `name in changed` lookups here and in
  // `mountRenameWalk` see only the edge's own keys: an axis spelled like an
  // `Object.prototype` member ('constructor', 'toString') is not a rename.
  const changed: Record<string, string> = Object.create(null) as Record<string, string>
  for (const [o, n] of Object.entries(requested)) if (o !== n) changed[o] = n
  if (Object.keys(changed).length === 0) return
  const finals = new Set<string>()
  for (const name of declared) {
    const final = name in changed ? changed[name] : name
    if (finals.has(final)) {
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_IMPORT_RENAME_COLLISION,
        `${where}: \`index_set_rename\` maps two index sets onto '${final}'; post-rename names must be distinct within one mount edge (esm-spec §4.7 / §9.7.7)`,
      )
    }
    finals.add(final)
  }

  mountRenameWalk(root, changed)

  // Re-key the registry last, preserving declaration order, and rewrite each
  // ragged/derived `of` parent list (an index-set-name list — unlike a range's
  // `of`, which the walk deliberately leaves alone).
  const renamed: Record<string, unknown> = {}
  for (const [name, decl] of Object.entries(isets)) {
    if (isObject(decl)) {
      const d = decl as Record<string, unknown>
      if (Array.isArray(d.of)) {
        d.of = (d.of as unknown[]).map((e) =>
          typeof e === 'string' && e in changed ? changed[e] : e,
        )
      }
    }
    const final = name in changed ? changed[name] : name
    // A renamed axis may land on the name of an axis this edge does NOT rename
    // — one a mount nested inside the referenced document contributed. Deep
    // equality is idempotent; a disagreement is the §4.7 merge rule's own
    // `subsystem_index_set_conflict`.
    if (
      Object.prototype.hasOwnProperty.call(renamed, final) &&
      !indexSetDeclEqual(renamed[final], decl)
    ) {
      throw new EsmMachineryError(
        ERROR_CODES.SUBSYSTEM_INDEX_SET_CONFLICT,
        `${where}: \`index_set_rename\` maps index set '${name}' onto '${final}', which a mount nested inside the referenced document already contributes with a non-deep-equal declaration (esm-spec §4.7)`,
      )
    }
    renamed[final] = decl
  }
  root.index_sets = renamed
}
