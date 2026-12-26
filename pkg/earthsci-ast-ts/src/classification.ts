/**
 * The esm 1.0.0 classification API (esm-spec §6.3.1).
 *
 * The format declares TWO variable types, `unknown` and `parameter`. Everything
 * a solver additionally needs — which unknowns are ODE states, which are
 * observed, which are algebraic; which parameters are Brownian, discrete,
 * sampled, constant — is DERIVED from the equations and from each parameter's
 * `distribution` / `update`, never read off a declared type.
 *
 * Every binding exposes the same pure functions of a model, spelled in its own
 * idiom: snake_case in Julia, Python, Rust and Go; camelCase HERE and only
 * here. The semantics are identical; only the spelling differs.
 *
 * These functions are the ONLY sanctioned way to ask these questions. A site
 * that used to branch on `variable.type === 'state'` calls {@link isOdeState};
 * one that branched on `'observed'` calls {@link observedUnknowns}; `'brownian'`
 * and `'discrete'` call {@link brownianParameters} / {@link discreteParameters}.
 * Reading a declared type to answer a derived question is precisely what 1.0.0
 * removes.
 *
 * The cross-language oracle is `tests/conformance/classification/`.
 */

import { inLeftHandFrame } from './expression.js'
import type {
  Equation,
  Expression,
  ExpressionNode,
  Model,
  ModelVariable,
  SubsystemRef,
} from './types.js'
import type { ParameterUpdate, ParameterUpdateSpec } from './types.js'

/** The four derived parameter categories (esm-spec §6.3.1). */
export type ParameterClass = 'brownian' | 'discrete' | 'sampled' | 'constant'

/** The three derived unknown categories (esm-spec §6.3.1). */
export type UnknownClass = 'ode_state' | 'observed' | 'algebraic'

/**
 * The MTK system type a model maps to. A model may still DECLARE the
 * deprecated value `"pde"` (esm 2.4.0); it is ignored ({@link declaredSystemKind}
 * reads it as absent), so it is not a kind.
 */
export type SystemKind = 'ode' | 'nonlinear' | 'sde'

function isExpressionNode(e: unknown): e is ExpressionNode {
  return typeof e === 'object' && e !== null && typeof (e as { op?: unknown }).op === 'string'
}

/** Lexicographic by UTF-8 code point, matching the conformance goldens. */
function sortedUnique(names: Iterable<string>): string[] {
  return [...new Set(names)].sort((a, b) => (a < b ? -1 : a > b ? 1 : 0))
}

function variableEntries(model: Model): [string, ModelVariable][] {
  return Object.entries(model.variables ?? {})
}

function equationsOf(model: Model): Equation[] {
  return Array.isArray(model.equations) ? model.equations : []
}

// ---------------------------------------------------------------------------
// Equation-LHS analysis
// ---------------------------------------------------------------------------

/**
 * The base variable name of an expression used as a DERIVATIVE TARGET, or
 * `undefined` when it is not one.
 *
 * A derivative LHS may be wrapped, and each wrapper credits the SAME base
 * variable as an ODE state:
 *   - `D(u)`                          → `u`
 *   - `D(u[i])`, i.e. `D(index(u,i))` → `u`
 *   - a `faq` whose `expr` is a `D(...)`
 */
export function derivativeTarget(expr: Expression): string | undefined {
  if (!isExpressionNode(expr)) return undefined

  if (expr.op === 'D') {
    // Only a STRUCTURAL D (wrt `t`, or absent) marks a time derivative. A
    // spatial `wrt` is a rewrite-target operator, not an ODE state.
    if (expr.wrt !== undefined && expr.wrt !== 't') return undefined
    const arg = expr.args?.[0]
    return arg === undefined ? undefined : baseVariableName(arg)
  }

  // A `faq` over a derivative: the reduction wraps the D, so look inside.
  if (expr.op === 'faq') {
    const inner = (expr as { expr?: Expression }).expr
    return inner === undefined ? undefined : derivativeTarget(inner)
  }

  return undefined
}

/**
 * The base variable a (possibly indexed) expression names: `u` → `u`,
 * `index(u, i)` → `u`, and an `aggregate` whose `expr` is an `index` — the
 * arrayed definition `y[i] ~ f(…)` as documents actually spell it — is that
 * index's base. Anything else is not a single named variable.
 *
 * The `aggregate` unwrap is the mirror of {@link derivativeTarget}'s: that one
 * already sees through the same shell for a `D` body, and esm-spec §6.3.1 reads
 * BOTH defining spellings through the LHS's base name ("an arrayed definition is
 * observed exactly as its scalar counterpart is"). Without it an array-shaped
 * observed written `aggregate{k}(index(w, k)) ~ …` was credited to nobody, so
 * {@link observedUnknowns} did not know it was an observed at all and
 * {@link algebraicUnknowns} claimed it by elimination — which §6.3.1 calls out
 * as load-bearing beyond bookkeeping, since `algebraic_unknowns` seeds the
 * CONTINUOUS cadence partition while an observed's cadence resolves through its
 * defining RHS.
 *
 * Only an `index` body unwraps. An `aggregate` whose body is a `D`
 * (`aggregate{k}(D(u[k]))`) is the whole-array spelling of a DERIVATIVE, which
 * makes an ODE state, not an observed; {@link derivativeTarget} owns that shape
 * and crediting it here would hand a state's tendency to the units and cadence
 * passes as if it were a definition.
 */
export function baseVariableName(expr: Expression): string | undefined {
  if (typeof expr === 'string') return expr
  if (isExpressionNode(expr) && expr.op === 'index') {
    const arg = expr.args?.[0]
    return arg === undefined ? undefined : baseVariableName(arg)
  }
  if (isExpressionNode(expr) && expr.op === 'faq') {
    const inner = (expr as { expr?: Expression }).expr
    if (inner !== undefined && isExpressionNode(inner) && inner.op === 'index') {
      return baseVariableName(inner)
    }
  }
  return undefined
}

export function isSubsystemRef(entry: unknown): entry is SubsystemRef {
  return entry !== null && typeof entry === 'object' && 'ref' in (entry as object)
}

/**
 * The child MODELS mounted on `model`. A `{ref}` stub carries no variables or
 * equations, and from 1.0.0 a data source is not a component — neither can be
 * flattened, so both are skipped.
 */
export function modelSubsystems(model: Model): Record<string, Model> {
  const out: Record<string, Model> = {}
  for (const [name, sub] of Object.entries(model.subsystems ?? {})) {
    if (isSubsystemRef(sub)) continue
    if (sub === null || typeof sub !== 'object') continue
    if (!('variables' in sub)) continue
    out[name] = sub as Model
  }
  return out
}

/**
 * The unknowns the models of a document target by a dotted name, each by its
 * full scoped name (esm-spec §4.6): `M.c` for `M.c ~ …` inside `M`, and `P.S.c`
 * for `S.c ~ …` inside its parent `P`. The per-model classification reads a
 * model's own names, so it does not see these.
 */
export interface DottedTargets {
  /** Named by a bare left-hand side, so inlined. */
  bare: Set<string>
  /** Defined by a left-hand side of either form. */
  defined: Set<string>
  /** Under a time derivative. */
  differentiated: Set<string>
}

/** The {@link DottedTargets} of `models` and their subsystems. */
export function dottedTargets(models: Iterable<readonly [string, Model]>): DottedTargets {
  const out: DottedTargets = { bare: new Set(), defined: new Set(), differentiated: new Set() }
  const visit = (path: string, model: Model): void => {
    const subsystems = modelSubsystems(model)
    const add = (set: Set<string>, name: string): void => {
      const [head] = name.split('.', 1)
      if (head === undefined || head === name) return
      // A subsystem's name is read here, any other from the top level.
      set.add(Object.hasOwn(subsystems, head) ? `${path}.${name}` : name)
    }
    for (const { lhs } of equationsOf(model)) {
      const state = derivativeTarget(lhs)
      if (state !== undefined) add(out.differentiated, state)
      const name = baseVariableName(lhs)
      if (name === undefined) continue
      add(out.defined, name)
      if (typeof lhs === 'string') add(out.bare, name)
    }
    for (const [name, sub] of Object.entries(subsystems)) visit(`${path}.${name}`, sub)
  }
  for (const [name, model] of models) visit(name, model)
  return out
}

/** True when any equation LHS in the model is a time derivative. */
function hasTimeDerivative(model: Model): boolean {
  return equationsOf(model).some((eq) => derivativeTarget(eq.lhs) !== undefined)
}

// ---------------------------------------------------------------------------
// Unknowns — these three sets PARTITION the model's unknowns
// ---------------------------------------------------------------------------

/** Names of every variable declared `unknown`, sorted. */
export function unknowns(model: Model): string[] {
  return sortedUnique(
    variableEntries(model)
      .filter(([, v]) => v.type === 'unknown')
      .map(([name]) => name),
  )
}

/** Names of every variable declared `parameter`, sorted. */
export function parameters(model: Model): string[] {
  return sortedUnique(
    variableEntries(model)
      .filter(([, v]) => v.type === 'parameter')
      .map(([name]) => name),
  )
}

/**
 * Unknowns appearing under `D(·, t)` on some equation LHS — the integrated
 * states.
 */
export function odeStates(model: Model): string[] {
  const declared = new Set(unknowns(model))
  const found: string[] = []
  for (const eq of equationsOf(model)) {
    const target = derivativeTarget(eq.lhs)
    if (target !== undefined && declared.has(target)) found.push(target)
  }
  return sortedUnique(found)
}

/** Membership test for {@link odeStates}. */
export function isOdeState(model: Model, name: string): boolean {
  return odeStates(model).includes(name)
}

/**
 * Unknowns an equation DEFINES — its LHS naming them, bare (`y ~ f(…)`) or
 * indexed (`y[i] ~ f(…)`, which defines the whole array `y`) — eliminable,
 * materializable (esm-spec §6.3.1). An unknown that is already an ODE state is
 * not observed.
 *
 * The split from {@link algebraicUnknowns} is SEMANTIC, not syntactic: observed
 * when an equation defines the unknown, algebraic when it is only constrained.
 * The defining form is read through the LHS's BASE NAME, so an arrayed
 * definition is observed exactly as its scalar counterpart is; only a genuine
 * expression LHS, one that names no single variable (`H*H*SO4 ~ Ksp`), is an
 * implicit constraint (esm-spec §6.3.1).
 *
 * Note that *eliminable* is not *inlineable*: a scalar observed is eliminated
 * by substituting its definition into every consumer, while an arrayed one
 * materializes into a buffer its consumers index. Both are observed; a caller
 * that wants the strict inlineable form asks {@link observedDefinitions} for it
 * with `bareOnly`.
 */
export function observedUnknowns(model: Model): string[] {
  const declared = new Set(unknowns(model))
  const states = new Set(odeStates(model))
  const found: string[] = []
  for (const eq of equationsOf(model)) {
    const name = baseVariableName(eq.lhs)
    if (name === undefined) continue
    if (declared.has(name) && !states.has(name)) found.push(name)
  }
  return sortedUnique(found)
}

/**
 * The DEFINING EXPRESSION of every observed unknown: the RHS of the equation
 * whose LHS names it, bare (`y ~ f(…)`) or indexed (`y[i] ~ f(…)`), as
 * {@link inLeftHandFrame} gives it.
 *
 * An observed unknown's definition lives in the model's `equations` array, not
 * on its variable declaration; every pass that needs the definition reads it
 * through this function.
 *
 * Only the first equation for a name is recorded: a second one is an unbalanced
 * system, which {@link validateEquationBalance} reports rather than this.
 */
export function observedDefinitions(
  model: Model,
  options?: { bareOnly?: boolean },
): Map<string, Expression> {
  const observed = new Set(observedUnknowns(model))
  const bareOnly = options?.bareOnly === true
  const defs = new Map<string, Expression>()
  for (const eq of equationsOf(model)) {
    // `bareOnly` restricts to the strict `y ~ f(…)` form — the observeds that
    // are eliminable by INLINING, as opposed to an arrayed definition
    // (`y[i] ~ f(…)`) which materializes into a buffer its consumers index.
    if (bareOnly && typeof eq.lhs !== 'string') continue
    const name = baseVariableName(eq.lhs)
    if (name === undefined) continue
    if (!observed.has(name) || defs.has(name)) continue
    defs.set(name, inLeftHandFrame(eq.lhs, eq.rhs))
  }
  return defs
}

/**
 * Unknowns constrained only implicitly — no equation names them on its LHS
 * (`H*H*SO4 ~ Ksp`). Everything left once the ODE states and the observed
 * unknowns are removed; defining this set by elimination is what makes the
 * three sets a partition by construction.
 */
export function algebraicUnknowns(model: Model): string[] {
  const states = new Set(odeStates(model))
  const observed = new Set(observedUnknowns(model))
  return unknowns(model).filter((n) => !states.has(n) && !observed.has(n))
}

// ---------------------------------------------------------------------------
// Parameters — these four sets PARTITION the model's parameters
// ---------------------------------------------------------------------------

/** The update rules of a parameter, normalized to an array (possibly empty). */
export function updateRules(spec: ParameterUpdateSpec | undefined): ParameterUpdate[] {
  if (spec === undefined) return []
  return Array.isArray(spec) ? [...spec] : [spec]
}

/**
 * The derived class of ONE parameter. Exported because the cadence pass seeds
 * its leaves from this rather than re-deriving the categories locally
 * (CONFORMANCE_SPEC §5.7.2).
 */
export function parameterClass(variable: ModelVariable): ParameterClass {
  const rules = updateRules(variable.update)
  // Brownian iff ANY rule is `wiener`. The schema forbids `wiener` inside an
  // update array, so in practice an array always means discrete — but testing
  // every rule keeps this correct without relying on that.
  if (rules.some((r) => r.kind === 'wiener')) return 'brownian'
  if (rules.length > 0) return 'discrete'
  if (variable.distribution !== undefined) return 'sampled'
  return 'constant'
}

function parametersOfClass(model: Model, cls: ParameterClass): string[] {
  return sortedUnique(
    variableEntries(model)
      .filter(([, v]) => v.type === 'parameter' && parameterClass(v) === cls)
      .map(([name]) => name),
  )
}

/** Parameters whose `update.kind` is `wiener` — the SDE noise sources. */
export function brownianParameters(model: Model): string[] {
  return parametersOfClass(model, 'brownian')
}

/** Parameters carrying any OTHER update — piecewise-constant between refreshes. */
export function discreteParameters(model: Model): string[] {
  return parametersOfClass(model, 'discrete')
}

/** Parameters with a `distribution` and no `update` — drawn once at setup. */
export function sampledParameters(model: Model): string[] {
  return parametersOfClass(model, 'sampled')
}

/** Parameters with neither a `distribution` nor an `update` — plain constants. */
export function constantParameters(model: Model): string[] {
  return parametersOfClass(model, 'constant')
}

// ---------------------------------------------------------------------------
// System kind
// ---------------------------------------------------------------------------

/**
 * The system kind DERIVED from the equations and the parameter updates.
 *
 * FIRST match wins, and the order is normative
 * (`tests/conformance/classification/manifest.json`, `system_kind_order`):
 *
 *   1. `sde`       — any Brownian parameter.
 *   2. `nonlinear` — no time-derivative equation at all.
 *   3. `ode`       — otherwise.
 *
 * Spatial derivatives do not affect the kind: there is no `pde` kind (dropped
 * at esm 2.4.0), so a model with a spatial `D` is classified by the same rules
 * as any other.
 */
export function systemKind(model: Model): SystemKind {
  if (brownianParameters(model).length > 0) return 'sde'
  if (!hasTimeDerivative(model)) return 'nonlinear'
  return 'ode'
}

/**
 * The model's explicit `system_kind` field, or `null` when absent. The
 * deprecated value `"pde"` (esm 2.4.0) counts as absent: the loader warns
 * `deprecated_system_kind` and the model is treated as its derived kind.
 */
export function declaredSystemKind(model: Model): SystemKind | null {
  const declared = model.system_kind as string | undefined
  if (declared === undefined || declared === 'pde') return null
  return declared as SystemKind
}

/**
 * The kind a caller choosing a solver actually asks for: the DECLARED
 * `system_kind` when the document states one, otherwise the DERIVED kind.
 *
 * API_SPEC.md §8 item 11 rules the family as three distinct questions plus this
 * one composition — {@link systemKind} derives, {@link declaredSystemKind}
 * reads the field, and this composes them as `declared ?? derived`. It never
 * returns `null`: an undeclared model still has a derived kind. Matches Go's
 * `EffectiveSystemKind`.
 */
export function effectiveSystemKind(model: Model): SystemKind {
  return declaredSystemKind(model) ?? systemKind(model)
}

// ---------------------------------------------------------------------------
// Whole-model classification
// ---------------------------------------------------------------------------

/** Every derived set for one model node, as the conformance goldens spell it. */
export interface ModelClassification {
  odeStates: string[]
  observedUnknowns: string[]
  algebraicUnknowns: string[]
  brownianParameters: string[]
  discreteParameters: string[]
  sampledParameters: string[]
  constantParameters: string[]
  systemKind: SystemKind
  declaredSystemKind: SystemKind | null
}

/** Classify one model node. */
export function classifyModel(model: Model): ModelClassification {
  return {
    odeStates: odeStates(model),
    observedUnknowns: observedUnknowns(model),
    algebraicUnknowns: algebraicUnknowns(model),
    brownianParameters: brownianParameters(model),
    discreteParameters: discreteParameters(model),
    sampledParameters: sampledParameters(model),
    constantParameters: constantParameters(model),
    systemKind: systemKind(model),
    declaredSystemKind: declaredSystemKind(model),
  }
}

/**
 * Classify every model node in a document, keyed by DOT-PATH from the document
 * root, so a subsystem is `Parent.Child`. Classification is per model NODE, not
 * per document: the names inside each list are LOCAL to that model and are not
 * namespaced. A binding that flattens the document first and classifies once
 * returns one merged answer instead of a scoped answer per node.
 */
export function classifyDocument(models: { [k: string]: unknown }): {
  [path: string]: ModelClassification
} {
  const out: { [path: string]: ModelClassification } = {}

  const visit = (path: string, node: unknown): void => {
    if (typeof node !== 'object' || node === null) return
    const candidate = node as Partial<Model> & { subsystems?: { [k: string]: unknown } }
    // A subsystem may be a `$ref` stub or (pre-1.0.0 documents aside) some other
    // non-model entry; only a node with variables is a model node.
    if (candidate.variables !== undefined) {
      out[path] = classifyModel(candidate as Model)
    }
    for (const [childName, child] of Object.entries(candidate.subsystems ?? {})) {
      visit(`${path}.${childName}`, child)
    }
  }

  for (const [name, model] of Object.entries(models ?? {})) {
    visit(name, model)
  }
  return out
}
