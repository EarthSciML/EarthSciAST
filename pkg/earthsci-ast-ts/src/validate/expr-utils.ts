/**
 * Expression-tree walkers and reference-resolution utilities shared by the
 * structural-validation check modules.
 *
 * Leaf module (no dependency on other `validate/` files): the model-, reaction-,
 * and coupling-check modules import these helpers, and the orchestrator imports
 * {@link isInlineModel}.
 */

import { boundLoopSymbols, forEachChild, forEachUnboundName, isExprNode } from '../expression.js'
import type { Expr } from '../expression.js'
import type { ExpressionScope } from '../traverse.js'
import type {
  EsmFile,
  ExpressionNode,
  Model,
  ReactionSystem,
  Expression,
  SubsystemRef,
} from '../types.js'
import { instanceDeclaration } from './placeholder-instances.js'

/**
 * Narrow a `models` / `subsystems` map value to an inline Model.
 *
 * The `'kind' in v` half of this test is gone with the inline data loader it
 * was there to exclude: from 1.0.0 a data source is not a component and cannot
 * appear in either map.
 */
export function isInlineModel(v: Model | SubsystemRef): v is Model {
  return !('ref' in v)
}

// ---------------------------------------------------------------------------
// Expression-tree walkers. Each visits every expression-bearing child through
// `forEachChild` (expression.ts). `join` is not one of them, so its `on` operands
// are never surfaced as references.
// ---------------------------------------------------------------------------

/**
 * Every variable name in an expression, once each in visiting order, whether or
 * not an enclosing node binds it. {@link unboundReferences} leaves the bound ones
 * out.
 */
export function extractVariableReferences(expr: Expression): string[] {
  const variables = new Set<string>()
  const visit = (node: Expr): void => {
    if (typeof node === 'string') variables.add(node)
    else if (isExprNode(node)) forEachChild(node, visit)
  }
  visit(expr)
  return [...variables]
}

/**
 * The names an expression reads that must be declared, once each in visiting
 * order: those no enclosing node binds ({@link indexSymbolsAt}) and `bound` does
 * not hold. A node binds its symbols inside itself only (esm-spec §4.3.1), so
 * the `k` of `k + faq{k}(…)` is read. A qualified name is always read, in an
 * index position too.
 *
 * With `indexSets`, a bare `integral` bound that names one of them is an axis
 * (§9.7.7) and is left out.
 */
export function unboundReferences(
  expr: Expression,
  bound: ReadonlySet<string> = new Set(),
  indexSets?: EsmFile['index_sets'],
): string[] {
  const references = new Set<string>()
  forEachUnboundName(
    expr,
    (name, parent, field) => {
      const axis =
        parent?.op === 'integral' &&
        (field === 'lower' || field === 'upper') &&
        Object.hasOwn(indexSets ?? {}, name)
      if (!axis) references.add(name)
    },
    (node) => indexSymbolsAt(node).filter((name) => !name.includes('.')),
    bound,
  )
  return [...references]
}

/**
 * The index symbols the left-hand side of an equation binds around the variable
 * it defines or differentiates: the loop symbols of `faq{i}(y[i])`, the
 * subscripts of `index(y, i)`, under a `D` or not. They are in scope on the
 * right-hand side.
 */
function lhsTargetSymbols(lhs: Expression): Set<string> {
  const symbols = new Set<string>()
  let target: Expression | undefined = lhs
  while (target !== undefined && isExprNode(target)) {
    if (target.op === 'D') {
      target = target.args[0]
      continue
    }
    if (target.op !== 'faq' && target.op !== 'index') break
    for (const symbol of indexSymbolsAt(target)) symbols.add(symbol)
    target = target.op === 'faq' ? target.expr : undefined
  }
  return symbols
}

/**
 * The names this node binds for its children: iteration positions rather than
 * declared variables. They are a `faq`'s `output_idx` and `ranges` keys, an
 * `integral`'s variable, the bare positions of `index(array, i, j, …)`, a
 * `makearray`'s grid indices, and the parameter names of `apply_operator`
 * `bindings`.
 */
export function indexSymbolsAt(node: ExpressionNode): string[] {
  const symbols: string[] = []
  // Aggregate output indices are bound loop variables.
  if (node.op === 'faq') {
    for (const idx of node.output_idx || []) {
      if (typeof idx === 'string') symbols.push(idx)
    }
  }

  // `ranges` keys are bound loop variables.
  if (node.ranges && typeof node.ranges === 'object') {
    for (const key of Object.keys(node.ranges)) symbols.push(key)
  }

  // `integral` binds its INTEGRATION VARIABLE: schema `var` is "the name of the
  // spatial dimension being integrated over". It is a bound symbol exactly like
  // an aggregate's `output_idx`, and it is in scope inside the integrand AND
  // the bounds — the partial/cumulative form writes `upper: "x"`, naming the
  // integration variable itself (tests/valid/integral_operator_pide.esm).
  // Without this, integrating over any axis not in the conventional x/y/z set
  // would report the integration variable as an undefined variable.
  if (node.op === 'integral' && typeof node.var === 'string') {
    symbols.push(node.var)
  }

  if (node.op === 'index') {
    // index(array, pos1, pos2, ...): positions after the array head are
    // index expressions; bare-name positions are bound index symbols.
    for (let i = 1; i < node.args.length; i++) {
      const pos = node.args[i]
      if (typeof pos === 'string') symbols.push(pos)
    }
  }

  // A stencil's grid indices are written only as subscripts: the `i` of
  // `index(u, i)` in one value is the `i` of `index(u, i + 1)` in another.
  if (node.op === 'makearray') symbols.push(...freeSubscripts(node))

  // apply_operator bindings map its formal parameter names, which
  // are template-local and not references in the enclosing scope.
  if (node.bindings && typeof node.bindings === 'object') {
    for (const key of Object.keys(node.bindings)) symbols.push(key)
  }
  return symbols
}

/** Whether a left-hand side is a gather `index(V, …)` of a named variable,
 * nested gathers included. */
function isBareIndex(lhs: unknown): boolean {
  if (typeof lhs !== 'object' || lhs === null) return false
  const n = lhs as { op?: string; args?: unknown[] }
  const head = n.args?.[0]
  return n.op === 'index' && (typeof head === 'string' || isBareIndex(head))
}

/** The `output_idx` of the right-hand `faq` when `lhs` is a bare-index
 * definition, the one form that takes its subscripts from there. */
export function rhsOutputIdx(lhs: unknown, rhs: unknown): Set<string> {
  const out = new Set<string>()
  if (typeof rhs !== 'object' || rhs === null || !('op' in rhs)) return out
  const n = rhs as { op: string; output_idx?: unknown[] }
  if (n.op !== 'faq' || !isBareIndex(lhs)) return out
  for (const x of n.output_idx ?? []) if (typeof x === 'string') out.add(x)
  return out
}

/**
 * The symbols in scope at each site of `scope` before its own nodes bind any. An
 * equation's right-hand side sees {@link lhsTargetSymbols}, and the left-hand
 * side of a bare-index definition sees {@link rhsOutputIdx}; any other site
 * starts with none.
 */
export function siteBinders(scope: ExpressionScope): ReadonlySet<string>[] {
  const [lhs, rhs] = scope
  if (lhs === undefined || rhs === undefined) return scope.map(() => new Set<string>())
  return [rhsOutputIdx(lhs.expr, rhs.expr), lhsTargetSymbols(lhs.expr)]
}

/** The bare `index` subscripts under `node` that no `faq` or `integral` binds. */
function freeSubscripts(node: ExpressionNode, bound: readonly string[] = []): string[] {
  const inner = [...bound, ...boundLoopSymbols(node as unknown as Record<string, unknown>)]
  const found =
    node.op === 'index'
      ? node.args.slice(1).filter((a): a is string => typeof a === 'string' && !inner.includes(a))
      : []
  forEachChild(node, (child) => {
    if (isExprNode(child)) found.push(...freeSubscripts(child, inner))
  })
  return found
}

/**
 * The variable a derivative differentiates. Either a bare name (`D(v)`) or the
 * array head of an `index` node (`D(index(v, i...))`) — the aggregate-IR form
 * that differentiates a single element of an arrayed state variable.
 */
function derivativeTargetVariable(arg: Expression): string | undefined {
  if (typeof arg === 'string') return arg
  if (isExprNode(arg)) {
    if (arg.op === 'index' && arg.args && arg.args.length > 0) {
      const head = arg.args[0]
      if (typeof head === 'string') return head
    }
  }
  return undefined
}

/**
 * The variable an equation LHS assigns to, peeling derivative, element-index,
 * and aggregate-output wrappers down to the underlying name. Used to credit a
 * relational / algebraic equation (e.g. the aggregate-IR `index(v, i) =
 * aggregate(...)` produced by distinct) that defines a state
 * variable without a time derivative.
 */
export function lhsAssignmentTarget(lhs: Expression): string | undefined {
  if (typeof lhs === 'string') return lhs
  if (isExprNode(lhs)) {
    switch (lhs.op) {
      case 'D':
      case 'index':
        return lhs.args && lhs.args.length > 0 ? lhsAssignmentTarget(lhs.args[0]) : undefined
      case 'faq':
        return lhs.expr !== undefined ? lhsAssignmentTarget(lhs.expr) : undefined
      default:
        return undefined
    }
  }
  return undefined
}

/**
 * Whether an equation's left-hand side writes an element or a region of an
 * array: an `index` or `faq` target, under at most one `D` (esm-spec §4.9.4,
 * "arrayed"). Such an equation marks its target as arrayed even when the
 * variable declares no `shape`.
 */
export function writesArrayPart(lhs: Expression): boolean {
  if (!isExprNode(lhs)) return false
  if (lhs.op === 'index' || lhs.op === 'faq') return true
  const inner = lhs.op === 'D' ? lhs.args?.[0] : undefined
  return inner !== undefined && writesArrayPart(inner)
}

/**
 * Count D(var, t) derivatives in an expression.
 *
 * Recognises the aggregate-IR derivative forms in addition to the bare
 * `D(v)`: an `index`-wrapped derivative `D(index(v, i))`, and a derivative
 * carried in an aggregate's contracted body (`aggregate(output_idx:[i],
 * expr: D(index(v, i)))`), whose `D` lives under `expr` rather than `args`.
 */
export function countDerivatives(expr: Expression): { [variable: string]: number } {
  const derivatives: { [variable: string]: number } = {}

  function visit(node: Expr): void {
    if (!isExprNode(node)) return
    if (node.op === 'D' && node.args.length >= 1) {
      const target = derivativeTargetVariable(node.args[0])
      if (target !== undefined) {
        derivatives[target] = (derivatives[target] || 0) + 1
      }
    }
    // Recurse over every expression-bearing child. An aggregate carries its
    // contracted body (and any LHS derivative) in `expr`, not `args`, which
    // `forEachChild` descends alongside `args`.
    forEachChild(node, (child) => visit(child))
  }

  visit(expr)
  return derivatives
}

/**
 * Does `component`, after navigating `pathParts` through its `subsystems` chain,
 * declare `variableName`? Shared by the file-root and enclosing-scope lookups
 * below, which differ only in WHERE the head segment is resolved.
 *
 * A model declares names in `variables`; a reaction system in `species` /
 * `parameters`. Reference stubs carry no `subsystems`, so navigation through
 * them simply fails.
 */
export function declaresName(
  component: Model | ReactionSystem | SubsystemRef,
  pathParts: string[],
  variableName: string,
): boolean {
  let current: Model | ReactionSystem | SubsystemRef = component
  for (const pathPart of pathParts) {
    const subsystems = 'subsystems' in current ? current.subsystems : undefined
    if (!subsystems || !subsystems[pathPart]) return false
    current = subsystems[pathPart] as Model | ReactionSystem | SubsystemRef
  }
  if ('variables' in current && !!current.variables && variableName in current.variables) {
    return true
  }
  return (
    ('species' in current && !!current.species && variableName in current.species) ||
    ('parameters' in current && !!current.parameters && variableName in current.parameters)
  )
}

/**
 * Resolve a scoped variable reference like `"Model.Subsystem.var"` (spec §4.6).
 *
 * `enclosing`, when supplied, is the component the reference was WRITTEN IN, and
 * it is tried FIRST. That is what lets a component name its OWN mounted
 * subsystem: the model `Photolysis` mounts a subsystem `Solar` and refers to
 * `Solar.solar_zenith_angle` — the entire point of subsystem inclusion, and the
 * shape of `tests/valid/lib_solar_subsystem_inclusion.esm`. Resolving only from
 * the FILE ROOT looked up a top-level system named `Solar`, found none, and
 * reported a valid, pinned fixture as an unresolved scoped reference.
 *
 * (This was invisible until reference integrity began checking observed
 * `expression`s — both fixtures hide the reference in one. It is the same class
 * of latent defect that fixing the false-negative hole is meant to surface.)
 *
 * Resolution: when the head segment is a key of the enclosing component's own
 * `subsystems`, the reference is read below the enclosing component ONLY, with
 * no fallback to the file root (esm-spec §4.6, Q-132). Any other dotted
 * reference is read from the file root (`models` / `reaction_systems`).
 */
export function resolveScopedReference(
  reference: string,
  esmFile: EsmFile,
  enclosing?: Model | ReactionSystem,
): boolean {
  return resolveScopedTarget(reference, esmFile, enclosing) !== undefined
}

/**
 * Where a scoped reference resolves, for a caller that needs the target and not
 * just whether there is one. `base` says which lookup succeeded, with the
 * precedence of {@link resolveScopedReference}: `'enclosing'` when the head
 * segment is one of the enclosing component's own subsystems (so the target's
 * full scoped name is the enclosing component's scoped name, a dot, then the
 * reference), otherwise `'models'` or `'reaction_systems'` when it is a path
 * from the file root (the reference IS the target's full scoped name).
 * `undefined` for a bare name or a reference that resolves to nothing.
 */
export function resolveScopedTarget(
  reference: string,
  esmFile: EsmFile,
  enclosing?: Model | ReactionSystem,
): { base: 'enclosing' | 'models' | 'reaction_systems' } | undefined {
  const parts = reference.split('.')
  if (parts.length < 2) {
    return undefined // Not a scoped reference
  }

  const [systemName, ...pathParts] = parts
  const variableName = pathParts.pop()!

  // A first segment that is a key of the enclosing component's OWN subsystems
  // decides the reading (esm-spec §4.6 "References inside a component", Q-132):
  // the walk starts there and nowhere else, so a path that subsystem does not
  // declare is unresolved even when the same path read from the file root would
  // resolve (tests/invalid/scoped_ref_local_head_no_fallback.esm).
  const ownSubsystems = enclosing && 'subsystems' in enclosing ? enclosing.subsystems : undefined
  if (ownSubsystems && Object.hasOwn(ownSubsystems, systemName)) {
    const ownSubsystem = ownSubsystems[systemName]
    return ownSubsystem && declaresName(ownSubsystem, pathParts, variableName)
      ? { base: 'enclosing' }
      : undefined
  }

  // Try to find in models
  if (esmFile.models && esmFile.models[systemName]) {
    // An instance of an operator model's intermediate (esm-spec §6.4) stands in
    // a scope that no `subsystems` map holds, with the authored declaration.
    if (instanceDeclaration(reference, esmFile) !== undefined) return { base: 'models' }

    let current: Model | SubsystemRef = esmFile.models[systemName]

    // Navigate through subsystems (unresolved refs carry none, so navigation
    // simply fails for them)
    for (const pathPart of pathParts) {
      const subsystems: Model['subsystems'] =
        'subsystems' in current ? current.subsystems : undefined
      if (!subsystems || !subsystems[pathPart]) {
        return undefined
      }
      current = subsystems[pathPart]
    }

    // Check if variable exists
    return 'variables' in current && !!current.variables && variableName in current.variables
      ? { base: 'models' }
      : undefined
  }

  // Try to find in reaction systems
  if (esmFile.reaction_systems && esmFile.reaction_systems[systemName]) {
    let current: ReactionSystem | SubsystemRef = esmFile.reaction_systems[systemName]

    // Navigate through subsystems (unresolved refs carry none, so
    // navigation simply fails for them)
    for (const pathPart of pathParts) {
      const subsystems: ReactionSystem['subsystems'] =
        'subsystems' in current ? current.subsystems : undefined
      if (!subsystems || !subsystems[pathPart]) {
        return undefined
      }
      current = subsystems[pathPart]
    }

    // Check if species or parameter exists
    return ('species' in current && !!current.species && variableName in current.species) ||
      ('parameters' in current && !!current.parameters && variableName in current.parameters)
      ? { base: 'reaction_systems' }
      : undefined
  }

  // NOTE: there is no data-source branch. A loader-scoped reference like
  // "InitialConditions.O3_init" resolved in 0.x because a loader declared the
  // variables it exposed; from 1.0.0 a source declares none and is not a
  // scoped-name path root, so such a reference resolves to nothing and is
  // correctly reported unresolved (esm-spec 5.5).
  return undefined
}

/**
 * The full scoped name a reference written in `enclosing` (whose own scoped
 * name is `scope`, e.g. `"Chem.Sub"`) names, with the precedence of
 * {@link resolveScopedTarget}, or `undefined` when a dotted reference resolves
 * to nothing. A bare name is `scope` plus the name; it is not checked against
 * the declarations, so the caller decides whether it names anything.
 *
 * This is the one place a reference is turned into a document-wide name: the
 * `circular_dependency` graph (esm-spec §4.9.7) and the variable-bound checks
 * (esm-spec §6.3.2) both resolve through it, so they agree on what a
 * reference names.
 */
export function scopedNameFrom(
  reference: string,
  scope: string,
  enclosing: Model,
  esmFile: EsmFile,
): string | undefined {
  if (!reference.includes('.')) return `${scope}.${reference}`
  const target = resolveScopedTarget(reference, esmFile, enclosing)
  if (target === undefined) return undefined
  return target.base === 'enclosing' ? `${scope}.${reference}` : reference
}

/**
 * A reference written in `enclosing` (whose scoped name is `scope`) as a message
 * writes it (CONFORMANCE_SPEC §7.2). A bare name, or one whose first segment is
 * a local subsystem, is prefixed; any other dotted reference is read from the
 * top of the document, so it is already a full path whether or not it resolves.
 */
export function qualifiedReference(
  reference: string,
  scope: string,
  enclosing: Model | ReactionSystem,
): string {
  const [head] = splitScopedRef(reference)
  const isLocal = head === reference || Object.hasOwn(enclosing.subsystems ?? {}, head)
  return isLocal && scope !== '' && reference !== '' ? `${scope}.${reference}` : reference
}

/**
 * Split a scoped reference like `"System.var"` or `"System.Sub.var"` into its
 * head system segment and the ENTIRE remaining dotted path.
 *
 * Unlike a 2-limit split (`ref.split('.', 2)`), the remainder keeps every
 * trailing segment, so `"A.b.c"` → `["A", "b.c"]` rather than truncating to
 * `"b"`. This matches Go's `strings.SplitN(ref, ".", 2)` remainder semantics,
 * so the (system, variable-path) decomposition is identical across bindings.
 * Callers that need a scoped ref's system head and variable path share this
 * one helper (both `validateCouplingIntegrity` and `validateDataSourceReferences`
 * previously parsed the same field two incompatible ways).
 */
export function splitScopedRef(ref: string): [string, string] {
  const dot = ref.indexOf('.')
  if (dot < 0) return [ref, '']
  return [ref.slice(0, dot), ref.slice(dot + 1)]
}

/**
 * Return true if the expression tree references a variable by exact name
 * (string leaf match).
 */
export function expressionReferencesName(expr: Expr | undefined | null, name: string): boolean {
  if (expr === undefined || expr === null) return false
  if (typeof expr === 'string') return expr === name
  if (isExprNode(expr)) {
    let found = false
    forEachChild(expr, (child) => {
      if (!found && expressionReferencesName(child, name)) found = true
    })
    return found
  }
  return false
}
