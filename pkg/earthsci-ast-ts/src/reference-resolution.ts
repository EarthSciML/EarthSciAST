/**
 * Build-time reference resolution for the semiring-FAQ unified IR: the
 * intra-document node-id / index-set dependency DAG.
 *
 * Not to be confused with `./ref-loading.js`, which inlines cross-file
 * `{ "ref": ... }` subsystem mounts at load time — this module never touches
 * the filesystem; it wires id-addressed edges inside ONE document.
 *
 * It implements *node addressing* and *reference-edge resolution* — the hard
 * prerequisite the §6.1 cadence-partition pass of the
 * `semiring-faq-unified-ir` RFC calls out:
 *
 * > "node addressing — referencing a node by id — is a hard prerequisite: the
 * > pass cannot be built until `from_faq` and join references are real edges
 * > in this DAG."
 *
 * Three kinds of name/id reference become real, queryable graph edges
 * (RFC §6.1 "Propagation"):
 *
 * - an aggregate node → an index set it iterates (`ranges[*].from`);
 * - a `kind: "derived"` index set → its `from_faq` node (by stable id);
 * - an aggregate `join.on` factor → the factor it names.
 *
 * Like the Julia, Python, Rust and Go passes, this one walks the RAW parsed
 * document rather than the typed layer: `index_sets`, node `id`,
 * `ranges[*].from` and `join` are exactly the fields the typed layer drops, so
 * working the raw shape is what keeps the five bindings in step.
 *
 * PORTED FROM the Python binding (`earthsci_ast/reference_resolution.py`),
 * which is the most complete of the four: it registers every node BEFORE
 * resolving any reference (a two-step walk), so a `join.on` or `from_faq` may
 * name a node that appears later in the document. Rust's single-pass
 * `register_and_process` cannot do that. Vertex keys, edge kinds, error codes
 * and message shapes follow Python byte for byte.
 */

import { ERROR_CODES, EsmDiagnosticError } from './errors.js'
import { pointerToken } from './json-pointer.js'
import type { EsmFile, Model } from './types.js'

// --- error codes (stable; mirrored across every binding) --------------------

/** Undeclared name in a `ranges[*].from` reference. */
export const E_REF_UNDECLARED_INDEX_SET = 'E_REF_UNDECLARED_INDEX_SET'
/** A `kind: "derived"` index set's `from_faq` names no node id in the document. */
export const E_REF_UNKNOWN_FAQ_NODE = 'E_REF_UNKNOWN_FAQ_NODE'
/** A `join.on` factor reference names nothing in the node's scope. */
export const E_REF_UNRESOLVED_JOIN_FACTOR = 'E_REF_UNRESOLVED_JOIN_FACTOR'
/** A directed cycle exists among the reference edges. */
export const E_REF_CYCLE = 'E_REF_CYCLE'

/**
 * A reference could not be resolved, or the reference graph has a cycle.
 *
 * Carries the stable `code` (one of the `E_REF_*` constants above, or
 * `duplicate_node_id`) so callers and the cross-binding conformance suite can
 * assert on the failure mode. For a cycle, `cycle` holds the offending
 * vertex-key path.
 */
export class ReferenceResolutionError extends EsmDiagnosticError {
  declare code: string
  readonly cycle: string[] | undefined

  constructor(code: string, message: string, cycle?: string[]) {
    super(code, `ReferenceResolutionError(${code}): ${message}`)
    this.name = 'ReferenceResolutionError'
    this.cycle = cycle
  }
}

// --- vertex / edge model ----------------------------------------------------

/** The three kinds of vertex in the reference graph. */
export const VertexKind = {
  NODE: 'node',
  INDEX_SET: 'index_set',
  FACTOR: 'factor',
} as const
export type VertexKind = (typeof VertexKind)[keyof typeof VertexKind]

/** The three kinds of reference edge (RFC §6.1 "Propagation"). */
export const EdgeKind = {
  /** aggregate node → the index set it iterates (`ranges[*].from`). */
  RANGE_FROM: 'range_from',
  /** `kind: "derived"` index set → the node that materializes it (`from_faq`). */
  FROM_FAQ: 'from_faq',
  /** aggregate node → a factor named by `join.on`. */
  JOIN_FACTOR: 'join_factor',
} as const
export type EdgeKind = (typeof EdgeKind)[keyof typeof EdgeKind]

/**
 * A vertex in the reference graph, addressed by a kind-namespaced `key`.
 *
 * `key` is `` `${kind}:${name}` ``. For a `node` vertex, `name` is the node's
 * stable address: its explicit `id` when it has one, else its structural path
 * (e.g. `equations/0/rhs/expr`).
 */
export interface ReferenceVertex {
  key: string
  kind: VertexKind
  name: string
  op?: string
  nodeId?: string
  path?: string
}

/** A directed `source → target` edge: *source references / depends on target*. */
export interface ReferenceEdge {
  source: string
  target: string
  kind: EdgeKind
}

type RawObject = Record<string, unknown>

const isObject = (v: unknown): v is RawObject =>
  typeof v === 'object' && v !== null && !Array.isArray(v)

const isNode = (v: unknown): v is RawObject => isObject(v) && 'op' in v

const nodeKey = (addr: string): string => `${VertexKind.NODE}:${addr}`
const indexSetKey = (name: string): string => `${VertexKind.INDEX_SET}:${name}`
const factorKey = (name: string): string => `${VertexKind.FACTOR}:${name}`

/**
 * The resolved reference DAG for one model — the partition pass's input.
 *
 * Vertices are keyed by their kind-namespaced `key`. Edges point from a vertex
 * to a vertex it *depends on*, so a bottom-up {@link topologicalOrder} walk
 * visits each vertex after its dependencies — exactly the order
 * `class(n) = max(class(inputs))` propagation needs.
 */
export class ReferenceGraph {
  readonly model: string
  /** Insertion-ordered `key -> vertex`. */
  readonly vertices: Map<string, ReferenceVertex> = new Map()
  readonly edges: ReferenceEdge[] = []

  private readonly out: Map<string, string[]> = new Map()
  private readonly inn: Map<string, string[]> = new Map()

  constructor(model = '') {
    this.model = model
  }

  /** @internal */
  ensureVertex(vertex: ReferenceVertex): void {
    if (!this.vertices.has(vertex.key)) {
      this.vertices.set(vertex.key, vertex)
      if (!this.out.has(vertex.key)) this.out.set(vertex.key, [])
      if (!this.inn.has(vertex.key)) this.inn.set(vertex.key, [])
    }
  }

  /** @internal */
  addEdge(source: string, target: string, kind: EdgeKind): void {
    this.edges.push({ source, target, kind })
    const o = this.out.get(source)
    if (o) o.push(target)
    else this.out.set(source, [target])
    const i = this.inn.get(target)
    if (i) i.push(source)
    else this.inn.set(target, [source])
  }

  /** Vertices `key` references / depends on (its out-neighbours). */
  dependencies(key: string): string[] {
    return [...(this.out.get(key) ?? [])]
  }

  /** Vertices that reference / depend on `key` (its in-neighbours). */
  dependents(key: string): string[] {
    return [...(this.inn.get(key) ?? [])]
  }

  edgesOfKind(kind: EdgeKind): ReferenceEdge[] {
    return this.edges.filter((e) => e.kind === kind)
  }

  /**
   * A reference cycle as a vertex-key path, or `null` if acyclic.
   *
   * Three-colour DFS over the dependency edges, traversing sorted keys and
   * sorted neighbours so the reported path is deterministic and matches the
   * other bindings. The returned path is `[v, …, v]` (the repeated vertex
   * closes the cycle).
   */
  detectCycle(): string[] | null {
    const WHITE = 0
    const GREY = 1
    const BLACK = 2
    const colour = new Map<string, number>()
    for (const k of this.vertices.keys()) colour.set(k, WHITE)
    const order = [...this.vertices.keys()].sort()

    const visit = (start: string): string[] | null => {
      const stack: Array<[string, number]> = [[start, 0]]
      const path: string[] = [start]
      colour.set(start, GREY)
      while (stack.length > 0) {
        const top = stack[stack.length - 1]
        const [node, i] = top
        const neighbours = [...(this.out.get(node) ?? [])].sort()
        if (i < neighbours.length) {
          top[1] = i + 1
          const next = neighbours[i]
          if ((colour.get(next) ?? WHITE) === GREY) {
            const idx = path.indexOf(next)
            return [...path.slice(idx), next]
          }
          if ((colour.get(next) ?? WHITE) === WHITE) {
            colour.set(next, GREY)
            stack.push([next, 0])
            path.push(next)
          }
        } else {
          colour.set(node, BLACK)
          stack.pop()
          path.pop()
        }
      }
      return null
    }

    for (const start of order) {
      if (colour.get(start) === WHITE) {
        const cyc = visit(start)
        if (cyc !== null) return cyc
      }
    }
    return null
  }

  /**
   * Bottom-up order (dependencies before dependents).
   *
   * Throws {@link ReferenceResolutionError} (`E_REF_CYCLE`) if the graph is
   * cyclic — a cycle among reference edges is an out-of-scope
   * implicit/iterative solve (RFC §6.1 "Acyclicity").
   */
  topologicalOrder(): string[] {
    const cyc = this.detectCycle()
    if (cyc !== null) {
      throw new ReferenceResolutionError(
        E_REF_CYCLE,
        `reference cycle detected: ${cyc.join(' -> ')}`,
        cyc,
      )
    }
    // Kahn over the dependency DAG, emitting a dependency before its
    // dependents. Deterministic: repeatedly emit every not-yet-emitted key, in
    // sorted order, whose out-neighbours are all done.
    const emitted: string[] = []
    const done = new Set<string>()
    const keys = [...this.vertices.keys()].sort()
    while (emitted.length < this.vertices.size) {
      let progressed = false
      for (const k of keys) {
        if (done.has(k)) continue
        const deps = this.out.get(k) ?? []
        if (deps.every((d) => done.has(d))) {
          emitted.push(k)
          done.add(k)
          progressed = true
        }
      }
      /* c8 ignore next */
      if (!progressed) break // guarded by detectCycle above
    }
    return emitted
  }
}

/** Ops whose nodes are addressable FAQ vertices even without an explicit `id`. */
const AGGREGATE_OPS = new Set(['faq'])

/**
 * Resolve the reference edges of ONE `model` into a {@link ReferenceGraph}.
 *
 * @param model - the raw model object (as parsed, not the typed layer)
 * @param modelName - the model's key in the document, used in diagnostics
 * @param indexSets - the DOCUMENT-SCOPED `index_sets` registry. `esm-schema.json`
 *   declares `index_sets` only at document scope, as a sibling of `models`.
 *   {@link resolveReferences} reads it once from the document root and threads
 *   it into every model, which is how a caller normally arrives here. It is an
 *   OPTIONAL TRAILING argument — not a separate function, and not required
 *   (API_SPEC.md §8 item 17). A model-nested `index_sets` key (a pre-0.8.0
 *   document) is merged ON TOP, so a model-level entry wins a key collision,
 *   matching Go and Rust exactly.
 *
 * Throws {@link ReferenceResolutionError} on a duplicate node id, an undeclared
 * `ranges[*].from` index set, a `from_faq` naming no node, or an unresolved
 * `join.on` factor. Cycles are reported lazily by
 * {@link ReferenceGraph.topologicalOrder}, or eagerly by
 * {@link resolveReferences}.
 *
 * `from_faq` resolves at DOCUMENT scope (esm-spec.md §9.7.5). A caller holding
 * one model gets that model as its own document, which is the right answer for
 * a one-model document; {@link resolveReferences} is the document-scoped entry
 * point and resolves against every model's nodes.
 */
export function buildReferenceGraph(
  model: Model | RawObject,
  modelName = '',
  indexSets?: Record<string, unknown>,
): ReferenceGraph {
  return buildReferenceGraphImpl(model, modelName, indexSets, undefined)
}

/** One id-bearing expression node, as the `from_faq` scope sees it. */
interface DocNode {
  addr: string
  path: string
  op?: string
  model: string
}

/** The model members whose expression trees carry addressable nodes. */
const WALK_ROOTS = ['equations', 'initialization_equations'] as const

/**
 * Visit every expression node carrying an explicit `id` in `document`, with
 * its model and its path below `models/` (no leading slash).
 *
 * `from_faq` resolves at DOCUMENT scope (esm-spec.md §9.7.5): a document-scoped
 * `index_sets` entry is visible to every model, so the node it names may live in
 * any of them, and ids from different models share one namespace.
 */
function forEachDocumentNodeId(
  document: RawObject,
  visit: (id: string, path: string, node: RawObject, modelName: string) => void,
): void {
  const models = document.models
  if (!isObject(models)) return
  const walkModel = (model: unknown, prefix: string, modelName: string): void => {
    if (!isObject(model)) return
    for (const rootKey of WALK_ROOTS) {
      const walk = (value: unknown, path: string): void => {
        if (isObject(value)) {
          if (isNode(value)) {
            const rawId = value.id
            if (typeof rawId === 'string' && rawId !== '') {
              visit(rawId, `${prefix}/${path}`, value, modelName)
            }
          }
          for (const [k, v] of Object.entries(value)) walk(v, `${path}/${pointerToken(k)}`)
        } else if (Array.isArray(value)) {
          value.forEach((v, i) => walk(v, `${path}/${i}`))
        }
      }
      walk((model as RawObject)[rootKey], rootKey)
    }
    if (isObject(model.subsystems)) {
      for (const [name, sub] of Object.entries(model.subsystems)) {
        walkModel(sub, `${prefix}/subsystems/${pointerToken(name)}`, modelName)
      }
    }
  }
  for (const [modelName, model] of Object.entries(models)) {
    walkModel(model, `models/${pointerToken(modelName)}`, modelName)
  }
}

/**
 * Every explicit expression-node `id` in `document`, keyed by id. This pass
 * runs over all models BEFORE any single model's graph is built, because
 * uniqueness is a DOCUMENT-wide requirement: a duplicate `id` anywhere is
 * `duplicate_node_id` (esm-spec §4.7).
 */
function collectDocumentNodeIds(document: RawObject): Map<string, DocNode> {
  const nodes = new Map<string, DocNode>()
  forEachDocumentNodeId(document, (id, path, node, model) => {
    const first = nodes.get(id)
    if (first !== undefined) {
      throw new ReferenceResolutionError(
        ERROR_CODES.DUPLICATE_NODE_ID,
        `duplicate expression-node id '${id}' in document (at ${path} and ${first.path})`,
      )
    }
    nodes.set(id, {
      addr: id,
      path,
      op: typeof node.op === 'string' ? node.op : undefined,
      model,
    })
  })
  return nodes
}

/**
 * Every node whose `id` another node of `document` also carries (esm-spec
 * §4.7): ALL occurrences, as JSON Pointers, so no traversal order decides which
 * one is the duplicate. The structural half of `duplicate_node_id`, over the
 * same nodes {@link resolveReferences} registers.
 */
export function duplicateNodeIds(document: object): { id: string; path: string }[] {
  const sites = new Map<string, string[]>()
  forEachDocumentNodeId(document as RawObject, (id, path) => {
    const paths = sites.get(id)
    if (paths === undefined) sites.set(id, [`/${path}`])
    else paths.push(`/${path}`)
  })
  return [...sites].flatMap(([id, paths]) =>
    paths.length > 1 ? paths.map((path) => ({ id, path })) : [],
  )
}

/**
 * {@link buildReferenceGraph}, plus the document-wide `from_faq` scope.
 *
 * `documentNodes` is the map {@link collectDocumentNodeIds} builds over every
 * model. When it is `undefined` the model's own nodes are the scope.
 */
function buildReferenceGraphImpl(
  model: Model | RawObject,
  modelName: string,
  indexSets: Record<string, unknown> | undefined,
  documentNodes: Map<string, DocNode> | undefined,
): ReferenceGraph {
  const graph = new ReferenceGraph(modelName)
  const raw = model as RawObject

  // MERGE the document-scoped registry (1.0.0 / v0.8.0+, where `index_sets` is
  // a sibling of `models`) with any model-nested one (the pre-0.8.0 shape);
  // a model-level entry takes precedence on a key collision. This is Go's rule
  // in `reference_graph.go` verbatim, and Rust's, and Julia's; Python was the
  // odd one out (either/or) until the §9.7.5 work converged it, so all five
  // bindings now agree.
  const sets: RawObject = {}
  if (isObject(indexSets)) {
    for (const [k, v] of Object.entries(indexSets)) sets[k] = v
  }
  if (isObject(raw.index_sets)) {
    for (const [k, v] of Object.entries(raw.index_sets)) sets[k] = v
  }

  // Pass 1 — register declared index sets as vertices.
  for (const name of Object.keys(sets)) {
    graph.ensureVertex({ key: indexSetKey(name), kind: VertexKind.INDEX_SET, name })
  }

  // Pass 2 — walk every expression node of the model and of its inline
  // subsystems (the places `collectDocumentNodeIds` searches for a `from_faq`
  // producer); assign a stable address, register aggregate / id-bearing nodes,
  // and add the within-node reference edges (ranges[*].from, join.on). Also
  // build id -> address for from_faq. A node's outgoing edges must be in the
  // graph wherever pass 3 can point a derived index set at it, or a producer
  // that ranges over its own derived set would escape cycle detection.
  const localNodes = new Map<string, DocNode>()

  const registerNode = (node: RawObject, path: string): string | null => {
    const op = typeof node.op === 'string' ? node.op : undefined
    const rawId = node.id
    const nid = typeof rawId === 'string' && rawId !== '' ? rawId : undefined
    const isAgg = op !== undefined && AGGREGATE_OPS.has(op)
    // Only nodes that participate in addressing become vertices: the
    // aggregate/FAQ nodes and any node carrying an explicit id.
    if (!isAgg && nid === undefined) return null
    const addr = nid ?? path
    const key = nodeKey(addr)
    if (nid !== undefined) {
      const prior = localNodes.get(nid)
      if (prior !== undefined) {
        throw new ReferenceResolutionError(
          ERROR_CODES.DUPLICATE_NODE_ID,
          `duplicate expression-node id '${nid}' in model '${modelName}' ` +
            `(at ${path} and ${prior.path})`,
        )
      }
      localNodes.set(nid, { addr, path, op, model: modelName })
    }
    graph.ensureVertex({
      key,
      kind: VertexKind.NODE,
      name: addr,
      op,
      nodeId: nid,
      path,
    })
    return key
  }

  /**
   * Which binder class a `join` name resolves to, or `null`.
   *
   * An `on` key column is POLYMORPHIC (esm-spec §4.9.5): it may name a loop
   * symbol bound by the enclosing `ranges`, a document-scoped index set
   * (§9.7.5), or a declared component-local variable — a value-invention bin
   * buffer. A binding that diagnoses such a name "must do so against the
   * variable AND index-set registries", not against node-local names alone.
   *
   * The classes are tested in the order CONFORMANCE_SPEC §5.5.6 fixes, because
   * a node-local binder SHADOWS a same-named declared variable (esm-spec §4.3.1
   * permits one string to be a variable reference outside an aggregate and an
   * index symbol inside one):
   *
   * 1. a name the node BINDS — a `ranges` key or a symbolic `output_idx` entry
   *    — tested FIRST;
   * 2. a node-local string factor `arg`;
   * 3. a declared component-local variable (the model's variable registry);
   * 4. a document-scoped index set.
   *
   * Anything else is unresolvable and raises `E_REF_UNRESOLVED_JOIN_FACTOR`.
   * Nothing here widens the check to "accept any string": a name in none of the
   * four registries is still a typo and is still reported.
   */
  const joinBinderClass = (node: RawObject, name: unknown, variables: RawObject): string | null => {
    if (typeof name !== 'string' || name === '') return null
    // 1. node-local binders (these shadow a same-named variable)
    if (isObject(node.ranges) && name in node.ranges) return 'range'
    const outIdx = node.output_idx
    if (Array.isArray(outIdx)) {
      for (const o of outIdx) if (o === name) return 'output_idx'
    }
    // 2. node-local string factor args
    const args = node.args
    if (Array.isArray(args)) {
      for (const a of args) if (a === name) return 'arg'
    }
    // 3. the enclosing component's variable registry — where a bin buffer lives
    if (name in variables) return 'variable'
    // 4. the document-scoped index-set registry
    if (name in sets) return 'index_set'
    return null
  }

  const checkJoinName = (
    node: RawObject,
    name: unknown,
    variables: RawObject,
    key: string,
    path: string,
  ): void => {
    if (joinBinderClass(node, name, variables) === null) {
      throw new ReferenceResolutionError(
        E_REF_UNRESOLVED_JOIN_FACTOR,
        `join factor '${typeof name === 'string' ? name : ''}' of node ${key} names no ` +
          `range, output index, factor arg, declared variable, or index set in scope ` +
          `(model '${modelName}', at ${path})`,
      )
    }
  }

  const processNodeRefs = (
    node: RawObject,
    variables: RawObject,
    key: string,
    path: string,
  ): void => {
    // ranges[*].from -> index set
    const ranges = node.ranges
    if (isObject(ranges)) {
      for (const [idxName, spec] of Object.entries(ranges)) {
        if (isObject(spec) && 'from' in spec) {
          const target = spec.from
          if (typeof target !== 'string' || !(target in sets)) {
            throw new ReferenceResolutionError(
              E_REF_UNDECLARED_INDEX_SET,
              `range '${idxName}' of node ${key} references undeclared index set ` +
                `'${String(target)}' (model '${modelName}', at ${path})`,
            )
          }
          graph.addEdge(key, indexSetKey(target), EdgeKind.RANGE_FROM)
        }
      }
    }
    // join[*].on[*] -> factor
    const join = node.join
    if (Array.isArray(join)) {
      for (const clause of join) {
        if (!isObject(clause)) continue
        const on = clause.on
        if (!Array.isArray(on)) continue
        for (const pair of on) {
          if (!Array.isArray(pair) || pair.length === 0) continue
          const ref = pair[0] as string
          checkJoinName(node, ref, variables, key, path)
          // BOTH key columns are references (esm-spec §4.9.5). Only the LEFT one
          // carries the graph edge: the JOIN_FACTOR edge kind records the node's
          // own key-column dependency, and the right column is frequently a
          // document-scoped index set, which already has its own vertex kind.
          // The right column is DIAGNOSED here and left un-edged, which is what
          // makes `aggregate/join_filter.esm`'s ["src", "sourceType"] resolve
          // through the index-set class without inventing a `factor:sourceType`
          // twin of `index_set:sourceType`.
          //
          // A non-string right column is a SCHEMA defect
          // (tests/invalid/faq/join_on_key_not_string.esm pins it there)
          // and is not re-diagnosed as a reference error.
          if (pair.length > 1 && typeof pair[1] === 'string') {
            checkJoinName(node, pair[1], variables, key, path)
          }
          graph.ensureVertex({ key: factorKey(ref), kind: VertexKind.FACTOR, name: ref })
          graph.addEdge(key, factorKey(ref), EdgeKind.JOIN_FACTOR)
        }
      }
    }
  }

  // Two-step walk: register ALL nodes first (so every id is known before any
  // reference is resolved), then resolve within-node refs.
  const pending: Array<[RawObject, RawObject, string, string]> = []

  const walk = (value: unknown, path: string, variables: RawObject): void => {
    if (isObject(value)) {
      if (isNode(value)) {
        const key = registerNode(value, path)
        if (key !== null) pending.push([value, variables, key, path])
      }
      for (const [k, v] of Object.entries(value)) walk(v, `${path}/${pointerToken(k)}`, variables)
    } else if (Array.isArray(value)) {
      value.forEach((v, i) => walk(v, `${path}/${i}`, variables))
    }
  }

  // Each component's declared variable registry scopes its own `join` `on` key
  // columns: a column may name a component-local variable — a value-invention
  // bin buffer written by an earlier equation — one of the three binder classes
  // esm-spec §4.9.5 makes an `on` column polymorphic over. See `joinBinderClass`.
  const walkComponent = (component: RawObject, prefix: string): void => {
    const variables: RawObject = isObject(component.variables) ? component.variables : {}
    for (const rootKey of WALK_ROOTS) walk(component[rootKey], `${prefix}${rootKey}`, variables)
    if (isObject(component.subsystems)) {
      for (const [name, sub] of Object.entries(component.subsystems)) {
        if (isObject(sub)) walkComponent(sub, `${prefix}subsystems/${name}/`)
      }
    }
  }
  walkComponent(raw, '')

  for (const [node, variables, key, path] of pending) processNodeRefs(node, variables, key, path)

  // Pass 3 — derived index sets resolve their from_faq to a node by id, at
  // DOCUMENT scope (esm-spec.md §9.7.5): the producing node may live in any
  // model, since the registry entry naming it is visible to all of them.
  const faqScope = documentNodes ?? localNodes
  for (const [name, entry] of Object.entries(sets)) {
    if (!isObject(entry)) continue
    if (entry.kind !== 'derived') continue
    const faq = entry.from_faq
    const target = typeof faq === 'string' ? faqScope.get(faq) : undefined
    if (target === undefined) {
      throw new ReferenceResolutionError(
        E_REF_UNKNOWN_FAQ_NODE,
        `derived index set '${name}' references from_faq '${faq === undefined ? '' : String(faq)}', ` +
          `which is not the id of any expression node in the document`,
      )
    }
    // The producer may belong to another model; give this graph a vertex for it
    // so the edge has a real endpoint. Idempotent: a local producer was already
    // registered in pass 2.
    graph.ensureVertex({
      key: nodeKey(target.addr),
      kind: VertexKind.NODE,
      name: target.addr,
      op: target.op,
      nodeId: typeof faq === 'string' ? faq : undefined,
      path: target.path,
    })
    graph.addEdge(indexSetKey(name), nodeKey(target.addr), EdgeKind.FROM_FAQ)
  }

  return graph
}

/**
 * Resolve reference edges for EVERY model in `document`.
 *
 * Returns a `modelName -> ReferenceGraph` map. Throws
 * {@link ReferenceResolutionError} on any unresolved reference *or* reference
 * cycle (each model's graph is checked acyclic eagerly here).
 *
 * The document-scoped `index_sets` registry is read once from the top level and
 * threaded into every model, so a caller never assembles it by hand.
 *
 * Node ids are collected from EVERY model first, so a derived index set's
 * `from_faq` may name a producer in any model (esm-spec.md §9.7.5) and a
 * duplicate id anywhere in the document is an error.
 */
export function resolveReferences(document: EsmFile | RawObject): Map<string, ReferenceGraph> {
  const out = new Map<string, ReferenceGraph>()
  const raw = document as RawObject
  const models = raw.models
  if (!isObject(models)) return out
  const docIndexSets = isObject(raw.index_sets) ? raw.index_sets : {}
  const documentNodes = collectDocumentNodeIds(raw)
  for (const [modelName, model] of Object.entries(models)) {
    if (!isObject(model)) continue
    const graph = buildReferenceGraphImpl(model, modelName, docIndexSets, documentNodes)
    const cyc = graph.detectCycle()
    if (cyc !== null) {
      throw new ReferenceResolutionError(
        E_REF_CYCLE,
        `reference cycle in model '${modelName}': ${cyc.join(' -> ')}`,
        cyc,
      )
    }
    out.set(modelName, graph)
  }
  return out
}
