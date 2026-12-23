/**
 * Structural validators that operate on a single Model: equation/unknown
 * balance, reference integrity, event consistency, and unit-related checks
 * (physical constants, conversion factors, default units).
 */

import { declaredParameterSuffixes } from './inline-test-checks.js'
import { isExprNode, forEachChild } from '../expression.js'
import { icNodes, isInitializationEquation } from '../initialization.js'
import { isFloatLit, numericValue } from '../numeric-literal.js'
import { ERROR_CODES, EsmDiagnosticError } from '../errors.js'
import { parseUnit, tryParseUnit, dimsEqual, type ParsedUnit } from '../units.js'
import type {
  EsmFile,
  Model,
  Expression,
  ExpressionNode,
  AffectEquation,
  DiscreteEventTrigger,
} from '../types.js'
import type { Expr } from '../expression.js'
import type { StructuralError } from './types.js'
import {
  extractVariableReferences,
  collectIndexSymbols,
  lhsAssignmentTarget,
  countDerivatives,
  writesArrayPart,
  qualifiedReference,
  resolveScopedReference,
  expressionReferencesName,
  isInlineModel,
} from './expr-utils.js'
import { isAffineTempUnit } from './unit-format.js'
import { componentOf, pointerToken, qualifiedName } from '../json-pointer.js'
import { inlineArrayShapeFault, shapeExtents } from './inline-array-shape.js'
import { forEachExpressionScope, type ExpressionScope } from '../traverse.js'
import { documentDeclaredNames } from './coupling-checks.js'
import { observedDefinitions, updateRules } from '../classification.js'
import { CadenceSeeder, CadenceCycleError } from '../cadence.js'

/**
 * Check equation-unknown balance for a TOP-LEVEL model (esm-spec §4.9.4).
 *
 * **Where it is counted (Q-134).** The count covers the model together with its
 * INLINE subsystems at every depth: a parent may write the equation for a
 * subsystem's unknown (`D(Sub.x) ~ …`), so the two only balance together, and a
 * subsystem is never reported on its own. An unresolved `{ref}` mount
 * contributes nothing. An OPERATOR model (§6.4, one whose equations mention
 * `_var`) is not checked, because its equations only balance once composed;
 * nor is a coupled model, which the caller skips for the same reason.
 *
 * The check is **unknowns vs equations**, not *ODE states vs time-derivative
 * equations*. Since 1.0.0 it is also the only thing it COULD be: `unknown` is
 * the declared type, and ODE-state-ness is DERIVED from the very equations
 * being counted (§6.3.1), so counting derivatives to decide how many unknowns
 * need one is circular.
 *
 * An equation is CREDITED whichever form its LHS takes — a derivative LHS
 * (`D(x)/dt ~ …`), a bare-variable LHS (`x ~ …`, an observed or algebraic
 * equation), or an EXPRESSION LHS (`H*H*SO4 ~ Ksp`, an implicit algebraic
 * constraint). A checker crediting only a bare-variable derivative LHS
 * undercounts every algebraic equation in the system:
 * `tests/valid/nonlinear_isorropia_shape.esm` declares two unknowns and two
 * algebraic equations and is BALANCED, and reporting "1 ODE equation, 2
 * unknowns" there is a miscount, not a defect found.
 *
 * Initialization equations (§11.4, an equation that mentions `ic` anywhere)
 * have the separate balance of §11.4.3 and are not counted here.
 *
 * An ARRAYED unknown (Q-149) — one that declares a `shape`, or that some
 * equation writes element by element (an `index` or `faq` LHS) — counts as one
 * unknown, and all the equations writing it as one equation: an interior
 * stencil plus one equation per boundary is not three equations' worth. Whether
 * their regions cover it exactly once is checked at flatten, where the extents
 * are known.
 *
 * `unknowns` and `missing_equations_for` are paths relative to the model (`x`,
 * `Sub.x`), sorted. `missing_equations_for` names the unknowns nothing DEFINES
 * — the residue that preserves the discriminating power of the retired
 * `missing_observed_expr` code, which named exactly these. It is omitted when
 * empty.
 */
export function validateEquationBalance(model: Model, modelPath: string): StructuralError[] {
  const unknownNames: string[] = []
  // Unknowns that declare a `shape`, relative to the model (`u`, `Sub.u`).
  const shaped = new Set<string>()
  // Each counted equation's target relative to the model, `undefined` for one
  // that names none (an expression LHS), and whether it writes part of an array.
  const equations: { target: string | undefined; elementwise: boolean }[] = []
  // An unknown is DEFINED when some equation LHS names it, through any of the
  // derivative / element-index / aggregate-output wrappers. An expression LHS
  // (`H*H*SO4 ~ Ksp`) names none, so its unknowns are constrained implicitly
  // and count as undefined here — which is correct: they are what an unbalanced
  // algebraic system is missing an equation for. A name is credited relative to
  // the model, so `x` in subsystem `Sub` and `Sub.x` in the model meet.
  const defined = new Set<string>()
  let isOperator = false
  const collect = (component: Model, prefix: string): void => {
    for (const [name, variable] of Object.entries(component.variables || {})) {
      if (variable.type !== 'unknown') continue
      unknownNames.push(prefix + name)
      if (Array.isArray(variable.shape) && variable.shape.length > 0) shaped.add(prefix + name)
    }
    // INITIALIZATION equations (esm-spec §11.4: every equation that mentions
    // `ic`, on either side) hold at the start of the run only; they have their
    // own balance (§11.4.3) and are not counted here (§11.4.4 "Balance").
    for (const equation of component.equations || []) {
      if (isInitializationEquation(equation)) continue
      isOperator ||=
        expressionReferencesName(equation.lhs, '_var') ||
        expressionReferencesName(equation.rhs, '_var')
      for (const variable of Object.keys(countDerivatives(equation.lhs))) {
        defined.add(prefix + variable)
      }
      const target = lhsAssignmentTarget(equation.lhs)
      if (target !== undefined) defined.add(prefix + target)
      equations.push({
        target: target === undefined ? undefined : prefix + target,
        elementwise: writesArrayPart(equation.lhs),
      })
    }
    for (const [name, subsystem] of Object.entries(component.subsystems || {})) {
      if (isInlineModel(subsystem)) collect(subsystem, `${prefix}${name}.`)
    }
  }
  collect(model, '')

  if (isOperator) return []

  // An ARRAYED unknown (esm-spec §4.9.4, Q-149): it declares a shape, or some
  // equation writes it element by element. All the equations that write it count
  // as ONE equation; whether their regions cover it is checked at flatten.
  const arrayed = new Set(shaped)
  for (const { target, elementwise } of equations) {
    if (target !== undefined && elementwise) arrayed.add(target)
  }
  const arrayedTargets = new Set<string>()
  let equationCount = 0
  for (const { target } of equations) {
    if (target === undefined || !arrayed.has(target)) equationCount++
    else if (!arrayedTargets.has(target)) {
      arrayedTargets.add(target)
      equationCount++
    }
  }
  if (unknownNames.length === equationCount) return []

  unknownNames.sort()
  const missingEquations = unknownNames.filter((name) => !defined.has(name))
  return [
    {
      path: modelPath,
      code: ERROR_CODES.EQUATION_COUNT_MISMATCH,
      message: `Number of equations (${equationCount}) does not match number of unknowns (${unknownNames.length})`,
      details: {
        unknowns: unknownNames,
        equations: equationCount,
        ...(missingEquations.length > 0 ? { missing_equations_for: missingEquations } : {}),
      },
    },
  ]
}

/**
 * The Cartesian spatial-coordinate names that are IMPLICITLY declared — never
 * `undefined_variable`.
 *
 * A spatial coordinate is not a declared variable. In v0.8.0 a domain carries no
 * grid (spec §11: "A domain does not carry spatial-grid geometry"), so a
 * coordinate is "ordinary data associated with the spatial index" and is
 * referenced BY NAME from a coordinate expression — e.g. the expression initial
 * condition `ic(u) ~ 0.5*(1 + tanh((x - 0.3)/0.15))` in
 * `tests/valid/initial_conditions/expression_ignition_front_1d.esm`, where `x`
 * is the 1-D spatial coordinate and is declared nowhere. Flagging it as an
 * undefined variable rejected that valid, pinned fixture.
 *
 * Named axes (`lon`, `lat`, `lev`) need no entry here: they are `index_sets`
 * keys, which {@link validateReferenceIntegrity} already credits. This set is
 * only the conventional SHORT axes, matching the Python binding's
 * `_CLOSED_SHORT_AXES`.
 */
const SPATIAL_COORDINATE_NAMES: readonly string[] = ['x', 'y', 'z']

/**
 * The conventional coordinate names an INITIALIZATION equation — any equation
 * that mentions `ic`, on either side — may read undeclared (esm-spec §4.9.1
 * clause (iii), §11.4.3): its sides are coordinate expressions, so
 * `ic(u) ~ 2·lon`, `2·ic(u) ~ 2·lon` and `ic(u) + lon ~ 0` all read `lon` as a
 * coordinate. Any other undeclared name there is still `undefined_variable`
 * (`tests/invalid/undefined_variable_in_initialization_equation.esm`). The same
 * list as Julia `_CONVENTIONAL_COORDINATE_NAMES`, Rust
 * `CONVENTIONAL_COORDINATE_NAMES` and Go `conventionalCoordinateNames`.
 */
const INITIALIZATION_COORDINATE_NAMES: ReadonlySet<string> = new Set([
  ...SPATIAL_COORDINATE_NAMES,
  'lon',
  'lat',
  'lev',
])

/**
 * The independent (time) variable's name: the domain's `independent_variable`,
 * defaulting to `"t"` (spec §11.3). It is IMPLICITLY declared — spec §5.3's own
 * event example writes `t` in an equation with no declaration anywhere, and
 * `tests/valid/cadence/pure_pointwise.esm` writes the analytic forcing
 * `A*sin(omega*t)` in a file with no `domain` block at all.
 */
export function independentVariableName(esmFile: EsmFile): string {
  return esmFile.domain?.independent_variable || 't'
}

/**
 * The names every component may reference WITHOUT declaring them: the domain's
 * independent variable and the conventional spatial coordinates. Shared by the
 * model and reaction-system reference-integrity passes so the two cannot drift.
 */
export function implicitNames(esmFile: EsmFile): Set<string> {
  return new Set<string>([independentVariableName(esmFile), ...SPATIAL_COORDINATE_NAMES])
}

/** The names each `callback` coupling entry injects, by its `target_system`. */
function callbackInjectedNames(esmFile: EsmFile): Map<string, Set<string>> {
  const callbacks = new Map<string, Set<string>>()
  for (const entry of esmFile.coupling ?? []) {
    const { config } = entry as {
      config?: { target_system?: string; callback_variables?: { name?: unknown }[] }
    }
    const target = config?.target_system
    if (config === undefined || target === undefined) continue
    for (const variable of config.callback_variables ?? []) {
      if (typeof variable.name !== 'string') continue
      let names = callbacks.get(target)
      if (names === undefined) callbacks.set(target, (names = new Set()))
      names.add(variable.name)
    }
  }
  return callbacks
}

/**
 * The names the document declares for every expression of the top-level system
 * `systemName` and its subsystems without a declaration of their own: the
 * implicit names and those a `callback` coupling entry injects into it.
 */
export function systemImplicitNames(esmFile: EsmFile, systemName: string): Set<string> {
  const names = implicitNames(esmFile)
  for (const [target, injected] of callbackInjectedNames(esmFile)) {
    if (target.split('.')[0] === systemName) for (const name of injected) names.add(name)
  }
  return names
}

/** Why a name is reserved, for the `reserved_variable_name` details payload. */
type ReservedReason = 'independent_variable' | 'operator_placeholder'

/**
 * The names no declaration map may spell (spec §4.9.1.1).
 *
 * Two symbols, both GLOBALLY scoped: the document's independent variable and
 * the §6.4 operator placeholder. Same set the §4.3.1 `reserved_index_symbol`
 * binder rule uses, so the two rules cannot drift apart. (That sibling rule is
 * currently implemented only in the Rust binding; this one is in all five.)
 *
 * Spatial coordinate names are deliberately NOT here. They resolve as
 * coordinates only in a coordinate position (§11.4), and
 * `tests/valid/units_dimensional_analysis.esm` declares `x` as an ordinary
 * position variable.
 */
export function reservedDeclarationNames(esmFile: EsmFile): Map<string, ReservedReason> {
  return new Map<string, ReservedReason>([
    [independentVariableName(esmFile), 'independent_variable'],
    [OPERATOR_VAR_PLACEHOLDER, 'operator_placeholder'],
  ])
}

/**
 * `reserved_variable_name` for every key of one declaration map spelled with a
 * globally-scoped name (spec §4.9.1.1).
 *
 * The independent variable and `_var` are in scope in every component and are
 * resolved BY NAME, ahead of the declaration maps, so such a declaration is
 * unreachable — it does not shadow the implicit symbol, the implicit symbol
 * shadows it. That is why this is a hard error and not a lint (issue #200): the
 * offending document VALIDATED, a bare build reported the observed as having no
 * defining expression, and a build with a subsystem mounted handed every reader
 * of `t` the simulation clock instead, so `log(t)` was `-inf` at `t = 0` and
 * every number downstream was finite, plausible and wrong.
 */
export function validateReservedDeclarationNames(
  declarations: Record<string, unknown> | undefined,
  containerPath: string,
  owner: string,
  kind: string,
  esmFile: EsmFile,
): StructuralError[] {
  const errors: StructuralError[] = []
  if (!declarations) return errors
  const reserved = reservedDeclarationNames(esmFile)
  // Sorted, not authored, order: Go decodes `variables` into a plain map and
  // cannot reproduce the authored order at all, so sorted is the one ordering
  // all five bindings can agree on.
  for (const name of Object.keys(declarations).sort()) {
    const reason = reserved.get(name)
    if (!reason) continue
    const role =
      reason === 'independent_variable'
        ? "the document's independent variable"
        : 'the operator-model placeholder'
    errors.push({
      path: `${containerPath}/${pointerToken(name)}`,
      code: ERROR_CODES.RESERVED_VARIABLE_NAME,
      message: `${owner} declares a ${kind} named '${name}', which is ${role}`,
      details: { name, reserved_as: reason },
    })
  }
  return errors
}

/**
 * [[validateReservedDeclarationNames]] over a model's `variables`, recursing
 * into every INLINE subsystem (spec §4.9.1.1).
 *
 * A subsystem is a model, so its `variables` map declares symbols of the
 * assembled system exactly as the parent's does — and a MOUNTED subsystem is
 * the shape issue #200 was reported in, where every reader of `t` silently
 * received the simulation clock. A `ref` mount carries no `variables` key
 * until the resolver splices it in, and is skipped until then.
 */
export function validateReservedModelNames(
  model: Model,
  modelPath: string,
  owner: string,
  esmFile: EsmFile,
): StructuralError[] {
  const errors = validateReservedDeclarationNames(
    model.variables,
    `${modelPath}/variables`,
    owner,
    'variable',
    esmFile,
  )
  for (const [name, subsystem] of Object.entries(model.subsystems ?? {})) {
    if (!isInlineModel(subsystem)) continue
    errors.push(
      ...validateReservedModelNames(
        subsystem,
        `${modelPath}/subsystems/${pointerToken(name)}`,
        `Model '${name}'`,
        esmFile,
      ),
    )
  }
  return errors
}

/** The component maps whose keys a scoped reference walks, with a label each. */
const WALKED_KEY_TOP_LEVEL: ReadonlyArray<readonly [string, string]> = [
  ['models', 'Model'],
  ['reaction_systems', 'Reaction system'],
  ['coupling_roles', 'Coupling role'],
]
const WALKED_KEY_COMPONENT: ReadonlyArray<readonly [string, string]> = [
  ['variables', 'Variable'],
  ['species', 'Species'],
  ['parameters', 'Parameter'],
  ['subsystems', 'Subsystem'],
]

function isPlainObject(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value)
}

/**
 * The finding for one walked key, or `undefined` when the key is usable: an
 * empty key (esm-spec §4.9.1.6) is not a path segment at all, and a dotted one
 * (§4.9.1.3) is split by the walk, so it cannot be reached and can collide
 * with a path that can.
 */
function walkedKeyFinding(name: string, path: string, label: string): StructuralError | undefined {
  if (name === '') {
    return {
      path,
      code: ERROR_CODES.EMPTY_DECLARATION_KEY,
      message: `${label} key is empty, which is not a usable scoped path segment`,
      details: { name },
    }
  }
  if (name.includes('.')) {
    return {
      path,
      code: ERROR_CODES.DOTTED_DECLARATION_KEY,
      message: `${label} key '${name}' contains '.', which a scoped reference cannot reach`,
      details: { name },
    }
  }
  return undefined
}

/**
 * The declaration-name rules a scoped reference depends on, checked on the
 * document AS AUTHORED:
 *
 * - `dotted_independent_variable` (esm-spec §4.9.1.5): `domain.independent_variable`
 *   containing `.`. Every flat name of a declared variable contains a `.`, so a
 *   dotted independent variable can spell one.
 * - `empty_declaration_key` (§4.9.1.6) and `dotted_declaration_key` (§4.9.1.3)
 *   for every key that scoped references walk: the top-level `models`,
 *   `reaction_systems` and `coupling_roles`, and each inline component's
 *   `variables`, `species`, `parameters` and `subsystems`, recursing into inline
 *   subsystems at any depth.
 *
 * Runs ahead of the schema gate: the schema refuses all three (the
 * `independent_variable` pattern, `ComponentKey`'s pattern and minLength), and a
 * schema failure skips every structural check, but these findings must still be
 * reported. Index sets, templates, data sources, enums and metaparameters
 * legitimately carry dotted names (import prefixes) and are not checked.
 */
export function validateDeclarationKeys(document: unknown): StructuralError[] {
  const errors: StructuralError[] = []
  if (!isPlainObject(document)) return errors
  const domain = document.domain
  if (isPlainObject(domain)) {
    const iv = domain.independent_variable
    if (typeof iv === 'string' && iv.includes('.')) {
      errors.push({
        path: '/domain/independent_variable',
        code: ERROR_CODES.DOTTED_INDEPENDENT_VARIABLE,
        message: `Independent variable '${iv}' contains '.', which a flat variable name can spell`,
        details: { name: iv },
      })
    }
  }
  const check = (map: unknown, mapPath: string, label: string): void => {
    if (!isPlainObject(map)) return
    for (const name of Object.keys(map).sort()) {
      const finding = walkedKeyFinding(name, `${mapPath}/${pointerToken(name)}`, label)
      if (finding !== undefined) errors.push(finding)
    }
  }
  const walkComponent = (component: unknown, path: string): void => {
    // A `{ref}` mount carries no declarations until it is resolved.
    if (!isPlainObject(component) || 'ref' in component) return
    for (const [field, label] of WALKED_KEY_COMPONENT) {
      check(component[field], `${path}/${field}`, label)
    }
    const subsystems = component.subsystems
    if (!isPlainObject(subsystems)) return
    for (const name of Object.keys(subsystems).sort()) {
      walkComponent(subsystems[name], `${path}/subsystems/${pointerToken(name)}`)
    }
  }
  for (const [field, label] of WALKED_KEY_TOP_LEVEL) {
    const map = document[field]
    check(map, `/${field}`, label)
    if (field === 'coupling_roles' || !isPlainObject(map)) continue
    for (const name of Object.keys(map).sort()) {
      walkComponent(map[name], `/${field}/${pointerToken(name)}`)
    }
  }
  return errors
}

/**
 * The keys present in both the top-level `models` and `reaction_systems` maps,
 * sorted. The first segment of a scoped reference is looked up in either map
 * (esm-spec §4.6), so the two share one namespace (§4.9.1.4).
 */
function sharedComponentKeys(document: unknown): string[] {
  if (!isPlainObject(document)) return []
  const { models, reaction_systems: reactionSystems } = document
  if (!isPlainObject(models) || !isPlainObject(reactionSystems)) return []
  return Object.keys(reactionSystems)
    .filter((name) => Object.hasOwn(models, name))
    .sort()
}

/** The `duplicate_component_key` finding for a key both maps carry. */
function duplicateComponentKeyError(name: string): StructuralError {
  return {
    path: `/reaction_systems/${pointerToken(name)}`,
    code: ERROR_CODES.DUPLICATE_COMPONENT_KEY,
    message: `Reaction system key '${name}' is also a model key; top-level models and reaction systems share one namespace`,
    details: { name },
  }
}

/**
 * `duplicate_component_key` for every key that names both a top-level model
 * and a top-level reaction system (esm-spec §4.9.1.4), at the reaction
 * system's pointer: a scoped reference `X.c` could not tell which `X` it
 * starts from. Within one map, and within each `subsystems` map, keys are
 * distinct already, because a JSON object holds one value per key.
 */
export function validateDuplicateComponentKeys(document: unknown): StructuralError[] {
  return sharedComponentKeys(document).map(duplicateComponentKeyError)
}

/**
 * Every declaration-name finding: the {@link validateDeclarationKeys} rules,
 * then two top-level components sharing a key (§4.9.1.4). The load and flatten
 * boundaries refuse a document on the first.
 */
export function declarationKeyFindings(document: unknown): StructuralError[] {
  return [...validateDeclarationKeys(document), ...validateDuplicateComponentKeys(document)]
}

/** Refuse a {@link declarationKeyFindings} finding at the document load boundary. */
export function rejectDeclarationKeyFindings(document: unknown): void {
  const [finding] = declarationKeyFindings(document)
  if (finding !== undefined) throw diagnosticFor(finding)
}

/** The load-boundary error for a structural finding, carrying its pointer. */
export function diagnosticFor(finding: StructuralError): EsmDiagnosticError {
  return new EsmDiagnosticError(finding.code, `${finding.path}: ${finding.message}`, {
    ...finding.details,
    pointer: finding.path,
  })
}

/**
 * The inline array data a variable's `default` may carry (esm-spec §6.3),
 * recursing into every INLINE subsystem:
 *
 * - `array_default_without_shape`: on a variable that declares no `shape`
 *   (omitted, null or empty). Inline array data is a SHAPED variable's value —
 *   its nesting is matched against the declared shape — so with no shape there
 *   is nothing for the array to fill and no scalar reading of it.
 * - `inline_array_shape_mismatch`: on a shaped variable whose every axis has a
 *   load-time extent (`extents`), an array that does not match that shape. A
 *   shape with an axis sized only at build is the build's to refuse.
 */
export function validateArrayDefaults(
  model: Model,
  modelPath: string,
  extents: ReadonlyMap<string, number>,
): StructuralError[] {
  const errors: StructuralError[] = []
  const variables = model.variables ?? {}
  for (const name of Object.keys(variables).sort()) {
    const variable = variables[name]
    if (!variable || !Array.isArray(variable.default)) continue
    const path = `${modelPath}/variables/${pointerToken(name)}/default`
    if (Array.isArray(variable.shape) && variable.shape.length > 0) {
      const shape = variable.shape
      const known = shapeExtents(shape, extents)
      const fault = known && inlineArrayShapeFault(variable.default, shape, known)
      if (fault) {
        errors.push({
          path,
          code: ERROR_CODES.INLINE_ARRAY_SHAPE_MISMATCH,
          message: `Variable '${qualifiedName(path, name)}': ${fault} (esm-spec §6.3)`,
          details: { variable: name, shape, extents: known },
        })
      }
      continue
    }
    errors.push({
      path,
      code: ERROR_CODES.ARRAY_DEFAULT_WITHOUT_SHAPE,
      message:
        `Variable '${qualifiedName(path, name)}' has inline array data as its default but declares ` +
        "no shape; inline array data is a shaped variable's value (esm-spec §6.3)",
      details: { variable: name, variable_type: String(variable.type) },
    })
  }
  const subsystems = model.subsystems ?? {}
  for (const name of Object.keys(subsystems).sort()) {
    const subsystem = subsystems[name]
    if (!subsystem || !isInlineModel(subsystem)) continue
    errors.push(
      ...validateArrayDefaults(subsystem, `${modelPath}/subsystems/${pointerToken(name)}`, extents),
    )
  }
  return errors
}

/**
 * Check reference integrity for a model — across EVERY expression-bearing field,
 * not just `equations`.
 *
 * This used to walk `model.equations` and nothing else, which made an undefined
 * name anywhere ELSE in the document INVISIBLE: an observed variable's
 * `expression`, a solver `guess`, an event condition, an affect's RHS. That is a
 * false NEGATIVE — nothing caught it and no fixture pinned it, which is exactly
 * why it survived (and is the same blind spot that let several `units_*` invalid
 * fixtures hide their defect inside an observed expression).
 *
 * The fix is structural rather than a second hand-rolled walk. Two keystones
 * compose, and every name in the document is the product of the two:
 *
 *   - {@link forEachExpressionScope} (traverse.ts) enumerates WHICH expressions
 *     the component has and the JSON Pointer each one lives at;
 *   - `extractVariableReferences` / `collectIndexSymbols` descend INSIDE one
 *     expression through `forEachChild` (expression.ts), so every
 *     expression-bearing sidecar — `expr`, `filter`, `key`, `lower`, `upper`,
 *     `values`, `axes`, `bindings` — is visited, not just `args`.
 *
 * Adding a new expression position to the format now means teaching ONE
 * enumerator, instead of silently under-checking until someone notices.
 */
/**
 * (k) The COMPLETE set of sites at which a name may be DECLARED for a component
 * — the union a reference must be checked against (esm-spec §4.9.5).
 *
 * Reference integrity is only ever as good as this set. Miss a site and the
 * checker FALSELY REJECTS valid documents, which is the failure mode that made
 * the previous design so tempting: the orchestrator simply SKIPPED reference
 * integrity for any model appearing in a coupling entry, because such a model
 * legitimately names things it does not declare locally. That bought
 * false-positive safety at the cost of a total false NEGATIVE — an entire
 * coupled model went unchecked, and any undefined variable in it was invisible.
 *
 * The sites, exhaustively:
 *
 *   1. `variables` — states, parameters and observed alike (one map, §4.2).
 *   2. `index_sets` — the document-scoped registry; a `faq` may name a
 *      set positionally, so the name is an identifier, not a variable.
 *   3. BINDER symbols — `faq` `output_idx`, an `integral`'s integration
 *      `var`. Scope-local, so they are
 *      supplied per-scope by the caller, not here.
 *   4. IMPLICIT coordinates — the domain's `independent_variable` and the
 *      spatial coordinate names. Independent coordinates are not unknowns and
 *      never appear in `variables`.
 *   5. `_var` — the §6.4 operator-model placeholder, legal WHEREVER A STATE
 *      VARIABLE IS legal (equation LHS/RHS, event affects, `read_vars`) in a
 *      model that is operator-composed or is a coupling target. Substitution
 *      supplies its referent at composition time.
 *   6. COUPLING-INJECTED names — `coupling[i].config.callback_variables[j].name`,
 *      which a `callback` entry injects into `config.target_system`. These are
 *      real declarations made from OUTSIDE the component, and missing them is
 *      what falsely rejected `tests/coupling/callback_examples.esm`.
 *   7. Names reachable by SCOPED reference (`Other.x`, `Calendar.y`) — resolved
 *      separately by `resolveScopedReference`, against the file root AND the
 *      enclosing component's own mounted subsystems.
 *
 * With the union complete, a coupled model no longer needs an exemption: it is
 * checked like everything else, and the names coupling gives it are simply
 * DECLARED.
 */
export function referenceScopeIndex(esmFile: EsmFile) {
  const implicit = implicitNames(esmFile)
  for (const name of Object.keys(esmFile.index_sets ?? {})) implicit.add(name)

  // Coupled models share the document-wide declaration scope.
  let coupledNames: Set<string> | undefined
  const callbacks = callbackInjectedNames(esmFile)
  return (model: Model, modelName: string, isCoupled: boolean) => {
    const shared = isCoupled ? (coupledNames ??= documentDeclaredNames(esmFile)) : undefined
    const injected = callbacks.get(modelName)
    return (name: string) =>
      (model.variables !== undefined &&
        model.variables !== null &&
        Object.hasOwn(model.variables, name)) ||
      implicit.has(name) ||
      injected?.has(name) ||
      (isCoupled && (name === OPERATOR_VAR_PLACEHOLDER || shared?.has(name)))
  }
}

/**
 * The top-level systems that participate in coupling, by the FIRST segment of
 * each name a coupling entry gives in `systems`, `from` or `to` (a `systems`
 * entry `"A.B"` couples the top-level model `A`; esm-spec §4.9.4, Q-153). A
 * coupled model may read another composed system's variables by bare name, so
 * reference integrity checks it against the document-wide names
 * ({@link referenceScopeIndex}), and equation balance skips it.
 */
export function coupledTopLevelSystems(esmFile: EsmFile): Set<string> {
  const coupled = new Set<string>()
  for (const entry of esmFile.coupling ?? []) {
    const { systems, from, to } = entry as { systems?: unknown; from?: unknown; to?: unknown }
    const names = [...(Array.isArray(systems) ? systems : []), from, to]
    for (const name of names) {
      if (typeof name === 'string') coupled.add(name.split('.')[0]!)
    }
  }
  return coupled
}

export function validateReferenceIntegrity(
  model: Model,
  modelPath: string,
  esmFile: EsmFile,
  modelName: string,
  isCoupled = false,
  {
    scopeIndex = referenceScopeIndex(esmFile),
    equationsAndUpdatesOnly = false,
  }: {
    scopeIndex?: ReturnType<typeof referenceScopeIndex>
    equationsAndUpdatesOnly?: boolean
  } = {},
): StructuralError[] {
  const errors: StructuralError[] = []
  const isDeclared = scopeIndex(model, modelName, isCoupled)
  let referenceNames: ReadonlySet<string> | undefined
  const checkExpression = (
    expr: Expression,
    sitePath: string,
    boundSymbols: Set<string>,
    coordinatesInScope: boolean,
  ): void => {
    const isReference = /\/tests\/\d+\/assertions\/\d+\/reference$/.test(sitePath)
    // An equation site also names the equation, as the pinned details do.
    const equation = /\/equations\/(\d+)\/(?:lhs|rhs)$/.exec(sitePath)
    const at = equation === null ? {} : { equation_index: Number(equation[1]) }
    if (isReference) referenceNames ??= declaredParameterSuffixes(esmFile)
    const indexSets = esmFile.index_sets ?? undefined
    let icArguments: Set<string> | undefined
    for (const varRef of extractVariableReferences(expr, indexSets)) {
      // Inline reference solutions may read index-set names as coordinates (§6.6.5).
      if (
        isReference &&
        (referenceNames?.has(varRef) ||
          (indexSets !== undefined && Object.hasOwn(indexSets, varRef)))
      ) {
        continue
      }
      if (varRef.includes('.')) {
        // Scoped reference
        // `model` is the ENCLOSING scope: a reference to this model's own mounted
        // subsystem (`Solar.solar_zenith_angle`) resolves against it.
        // A head that is one of its own subsystem keys is read below it only
        // (esm-spec §4.6, Q-132), so the message says where the walk looked.
        if (!resolveScopedReference(varRef, esmFile, model)) {
          const head = varRef.slice(0, varRef.indexOf('.'))
          const local = model.subsystems !== undefined && Object.hasOwn(model.subsystems, head)
          // Initialization equations may read registered axes as coordinates,
          // while `ic` itself still requires a variable (§4.2, §11.4.2).
          if (
            !local &&
            coordinatesInScope &&
            indexSets !== undefined &&
            Object.hasOwn(indexSets, varRef)
          ) {
            icArguments ??= new Set(
              icNodes(expr).flatMap((node) => extractVariableReferences(node)),
            )
            if (!icArguments.has(varRef)) continue
          }
          errors.push({
            path: sitePath,
            code: ERROR_CODES.UNRESOLVED_SCOPED_REF,
            message: local
              ? `Scoped reference '${varRef}' cannot be resolved: '${head}' is a subsystem of ` +
                `'${componentOf(sitePath)}', which declares no '${varRef.slice(head.length + 1)}'`
              : `Scoped reference "${varRef}" cannot be resolved`,
            details: { variable: varRef, ...at },
          })
        }
        // `isDeclared` checks the COMPLETE declaration-site union (see
        // `referenceScopeIndex`); `boundSymbols` adds the binders in scope HERE.
      } else if (
        !isDeclared(varRef) &&
        !boundSymbols.has(varRef) &&
        !(coordinatesInScope && INITIALIZATION_COORDINATE_NAMES.has(varRef))
      ) {
        // Local reference
        errors.push({
          path: sitePath,
          code: ERROR_CODES.UNDEFINED_VARIABLE,
          message: `Variable "${qualifiedName(sitePath, varRef)}" referenced in equation is not declared`,
          details: { variable: varRef, ...at },
        })
      }
    }
  }

  // EVERY expression position the component carries — equations, observed
  // expressions, initialization equations, solver guesses, event triggers,
  // event conditions, and affect RHSs — each tagged with the JSON Pointer of
  // the field it lives in, so the error names the SIDECAR at fault and not just
  // the enclosing model.
  const checkScope = (scope: ExpressionScope): void => {
    // Binder-introduced index / contraction symbols (aggregate ranges and
    // output indices, `index` element positions, template binding names) are
    // iteration positions, not declared variables — collect them so they are not
    // flagged as undefined references. The scope is the unit: an equation's two
    // sides share one binder scope, so an `i` bound on the LHS is in scope on
    // the RHS.
    const boundSymbols = new Set<string>()
    for (const site of scope) {
      for (const symbol of collectIndexSymbols(site.expr)) boundSymbols.add(symbol)
    }
    // esm-spec §4.9.1 clause (iii), §11.4.3: an initialization equation — any
    // equation that mentions `ic`, on either side — may read a conventional
    // coordinate name undeclared.
    const coordinatesInScope =
      scope.length === 2 &&
      scope[0]!.path.endsWith('/lhs') &&
      scope[1]!.path.endsWith('/rhs') &&
      isInitializationEquation({ lhs: scope[0]!.expr, rhs: scope[1]!.expr })
    for (const site of scope) {
      checkExpression(site.expr, site.path, boundSymbols, coordinatesInScope)
    }
  }
  forEachExpressionScope(model, modelPath, checkScope, equationsAndUpdatesOnly)

  // A variable's `update` expressions — the `condition` / `crossing` trigger
  // `when` and the value `expression` — are read in the scope of the component
  // that declares the variable, by the same first-segment rule as its equations
  // (esm-spec §4.6 "References inside a component", Q-150; the §4.9.5 table).
  // Each is its own binder scope. A `from` binding's `unit_conversion` is
  // checked by `validateDataSourceExpressions`, in the same scope.
  for (const [name, variable] of Object.entries(model.variables ?? {})) {
    const array = Array.isArray(variable.update)
    updateRules(variable.update).forEach((rule, i) => {
      const base = `${modelPath}/variables/${pointerToken(name)}/update${array ? `/${i}` : ''}`
      const { when, expression } = rule as { when?: Expression; expression?: Expression }
      for (const [expr, field] of [
        [when, 'when'],
        [expression, 'expression'],
      ] as const) {
        if (expr === undefined || expr === null) continue
        checkExpression(expr, `${base}/${field}`, collectIndexSymbols(expr), false)
      }
    })
  }

  // NOTE: `missing_observed_expr` is retired at 1.0.0 and there is deliberately
  // no check here to replace it. An observed unknown is DEFINED BY AN EQUATION,
  // so an unknown with nothing defining it is no longer a malformed declaration
  // but an UNBALANCED SYSTEM — reported by `validateEquationBalance` above,
  // whose `missing_equations_for` detail names exactly the unknowns this code
  // used to name (esm-spec §4.9.4; tests/invalid/unknown_without_equation.esm).

  return errors
}

/**
 * Flag affect-equation LHS targets that are not declared variables. Shared by
 * the discrete-event `affects`, continuous-event `affects`, and continuous-event
 * `affect_neg` loops, which are byte-identical apart from the array path segment
 * and the human-readable context phrase.
 *
 * `phrase` is interpolated verbatim into the message, preserving the historical
 * per-site wording — "event affects" vs "continuous event affects" vs
 * "continuous event affect_neg" — which the cross-language goldens pin, so it is
 * NOT unified. `basePath` is the array's JSON path (e.g. `.../affects`); the
 * per-element `/${j}/lhs` suffix is appended here.
 */
function checkAffectTargets(
  affects: AffectEquation[] | null | undefined,
  declaredVariables: Set<string>,
  shown: (name: string) => string,
  basePath: string,
  phrase: string,
): StructuralError[] {
  const errors: StructuralError[] = []
  if (!affects) return errors
  for (let j = 0; j < affects.length; j++) {
    const affect = affects[j]
    if (!declaredVariables.has(affect.lhs)) {
      errors.push({
        path: `${basePath}/${j}/lhs`,
        code: ERROR_CODES.EVENT_VAR_UNDECLARED,
        message: `Variable "${shown(affect.lhs)}" in ${phrase} is not declared`,
        details: { variable: affect.lhs },
      })
    }
  }
  return errors
}

/**
 * `event_affects_parameter` — an event `affects` LHS naming a PARAMETER.
 *
 * From 1.0.0 events affect UNKNOWNS ONLY. A parameter that changes during a run
 * declares its own `update` block, so `discrete_parameters` and the event
 * `functional_affect` are gone and there is nothing left for an event to write
 * a parameter through. The defect is keyed off the AFFECTS TARGET, not off the
 * trigger kind, so it fires from a discrete event, a continuous event, or an
 * `event` coupling entry alike.
 *
 * The remedy names the legal spelling of the same intent. A fixed-interval
 * rewrite of a parameter is exactly `update: {kind: "schedule", interval}`, so
 * a `periodic` trigger gets that concrete replacement; every other trigger gets
 * the general advice, there being no single mechanical rewrite for it.
 */
function checkAffectsNoParameter(
  affects: AffectEquation[] | null | undefined,
  declaredParameters: Set<string>,
  shown: (name: string) => string,
  basePath: string,
  subject: string,
  baseDetails: Record<string, unknown>,
  trigger?: DiscreteEventTrigger,
): StructuralError[] {
  const errors: StructuralError[] = []
  if (!affects) return errors

  for (let j = 0; j < affects.length; j++) {
    const affect = affects[j]
    if (!declaredParameters.has(affect.lhs)) continue

    const periodicInterval =
      trigger !== undefined &&
      (trigger as { type?: string }).type === 'periodic' &&
      typeof (trigger as { interval?: unknown }).interval === 'number'
        ? (trigger as { interval: number }).interval
        : undefined

    const remedy =
      periodicInterval !== undefined
        ? `declare the change as update: {kind: "schedule", interval: ${periodicInterval}} on '${affect.lhs}' (esm-spec 5.4)`
        : `declare the change as the parameter's own update (esm-spec 5.4)`

    errors.push({
      path: `${basePath}/${j}`,
      code: ERROR_CODES.EVENT_AFFECTS_PARAMETER,
      message: `${subject} affects '${shown(affect.lhs)}', which is a parameter; an event may affect unknowns only`,
      details: {
        variable: affect.lhs,
        variable_type: 'parameter',
        ...baseDetails,
        ...(periodicInterval !== undefined ? { trigger_type: 'periodic' } : {}),
        remedy,
      },
    })
  }
  return errors
}

/**
 * The operator-style state-variable placeholder (spec §6.4): "The special
 * variable `"_var"` is a placeholder used in operator-style models. When coupled
 * via `operator_compose`, it is substituted with each matching state variable
 * from the target system."
 *
 * It is therefore a legal event-affect target and `read_vars` entry in a coupled
 * model, and is declared nowhere — substitution supplies its referent at
 * composition time.
 */
const OPERATOR_VAR_PLACEHOLDER = '_var'

/**
 * Check discrete parameters in events.
 *
 * `isCoupled` marks a model that participates in a coupling entry
 * (`operator_compose` / `couple` / `variable_map`). For such a model the
 * `_var` placeholder is a legal affect target — see
 * {@link OPERATOR_VAR_PLACEHOLDER}. This restores an internal consistency the
 * checker had lost: the orchestrator ALREADY skips reference integrity for a
 * coupled model precisely because its equations may name variables another
 * system provides, yet event consistency went on demanding that every affect
 * target be locally declared — so `tests/valid/full_coupled.esm`, whose
 * operator-composed `Transport` model affects `_var` exactly as §6.4 prescribes,
 * was rejected. Genuine undeclared targets are still flagged: only the one
 * spec-defined placeholder is admitted, and only where composition can bind it.
 */
export function validateEventConsistency(
  model: Model,
  modelPath: string,
  isCoupled = false,
): StructuralError[] {
  const errors: StructuralError[] = []
  const shown = (name: string): string => qualifiedReference(name, componentOf(modelPath), model)
  const declaredVariables = new Set(Object.keys(model.variables || {}))
  const declaredParameters = new Set(
    Object.entries(model.variables || {})
      .filter(([_, variable]) => variable.type === 'parameter')
      .map(([name, _]) => name),
  )
  if (isCoupled) {
    declaredVariables.add(OPERATOR_VAR_PLACEHOLDER)
  }

  // Check discrete events
  for (let i = 0; i < (model.discrete_events || []).length; i++) {
    const event = model.discrete_events![i]
    const eventPath = `${modelPath}/discrete_events/${i}`

    // Check affects variables
    errors.push(
      ...checkAffectTargets(
        event.affects,
        declaredVariables,
        shown,
        `${eventPath}/affects`,
        'event affects',
      ),
    )

    // An event may affect UNKNOWNS only (esm-spec §5.4).
    errors.push(
      ...checkAffectsNoParameter(
        event.affects,
        declaredParameters,
        shown,
        `${eventPath}/affects`,
        `Event '${event.name}'`,
        { event_name: event.name, event_type: 'discrete' },
        event.trigger,
      ),
    )
  }

  // Check continuous events
  for (let i = 0; i < (model.continuous_events || []).length; i++) {
    const event = model.continuous_events![i]
    const eventPath = `${modelPath}/continuous_events/${i}`

    // Check affects variables
    errors.push(
      ...checkAffectTargets(
        event.affects,
        declaredVariables,
        shown,
        `${eventPath}/affects`,
        'continuous event affects',
      ),
    )

    // Check affect_neg variables
    errors.push(
      ...checkAffectTargets(
        event.affect_neg,
        declaredVariables,
        shown,
        `${eventPath}/affect_neg`,
        'continuous event affect_neg',
      ),
    )
  }

  return errors
}

/**
 * Well-known physical constants whose declared units can be dimensionally
 * verified against a canonical form. Conservative on purpose — names chosen
 * to minimize collision with common non-constant uses (e.g., no `c` for
 * speed of light, which conflicts with concentration). Mirrors Python's
 * `units.KNOWN_PHYSICAL_CONSTANTS` (gt-j91l / gt-3tgv).
 */
const KNOWN_PHYSICAL_CONSTANTS: Array<{
  name: string
  canonical: string
  description: string
}> = [
  { name: 'R', canonical: 'J/(mol*K)', description: 'ideal gas constant' },
  { name: 'k_B', canonical: 'J/K', description: 'Boltzmann constant' },
  { name: 'N_A', canonical: '1/mol', description: 'Avogadro constant' },
]

/**
 * Flag parameters whose name matches a well-known physical constant but whose
 * declared units are dimensionally incompatible with the canonical form (e.g.,
 * `R` declared as `kcal/mol` — missing temperature — instead of `J/(mol*K)`).
 * Reports at the first observed-variable usage site in the same model;
 * otherwise at the declaration. Mirrors Python's
 * `units.UnitValidator._check_physical_constants`.
 */
export function validatePhysicalConstantUnits(model: Model, modelPath: string): StructuralError[] {
  const errors: StructuralError[] = []
  const variables = model.variables || {}

  for (const { name, canonical, description } of KNOWN_PHYSICAL_CONSTANTS) {
    const declaration = variables[name]
    if (!declaration) continue
    if (declaration.type !== 'parameter') continue
    const declared = declaration.units
    if (!declared) continue

    // An unparseable declaration is INDETERMINATE, not "different from
    // canonical" — we cannot prove a mismatch against a dimension we could not
    // read, so skip rather than report. (`parseUnit` is strict and would throw;
    // `tryParseUnit` is the fallible form.)
    const declaredUnit = tryParseUnit(declared)
    const canonicalUnit = tryParseUnit(canonical)
    if (declaredUnit === null || canonicalUnit === null) continue
    if (dimsEqual(declaredUnit.dims, canonicalUnit.dims)) continue

    // Which observed unknown USES this constant. Its definition is the RHS of
    // its bare-LHS equation, not a field on the variable (esm-spec §6.3.1).
    let usageName: string | undefined
    for (const [otherName, otherExpr] of observedDefinitions(model)) {
      if (expressionReferencesName(otherExpr, name)) {
        usageName = otherName
        break
      }
    }
    const targetName = usageName ?? name
    errors.push({
      path: `${modelPath}/variables/${pointerToken(targetName)}`,
      code: ERROR_CODES.UNIT_INCONSISTENCY,
      message: 'Physical constant used with incorrect dimensional analysis',
      details: {
        constant_name: name,
        constant_description: description,
        declared_units: declared,
        canonical_units: canonical,
      },
    })
  }
  return errors
}

/**
 * Flag observed variables whose expression has the shape `<numeric> * <var>`
 * (or `<var> * <numeric>`) when the declared output units and the source
 * variable's units are dimensionally compatible but the numeric literal
 * disagrees with the correct linear scale factor. Mirrors Python's
 * units.UnitValidator._check_conversion_factor (gt-nvdv) and Go's
 * checkConversionFactorConsistency (gt-abh1). Affine conversions
 * (e.g., degC→K) are excluded.
 */
export function validateConversionFactorConsistency(
  model: Model,
  modelPath: string,
): StructuralError[] {
  const errors: StructuralError[] = []
  const variables = model.variables || {}

  for (const [vname, expr] of observedDefinitions(model)) {
    const vdef = variables[vname]
    const lhsUnits = vdef?.units
    if (!lhsUnits) continue

    if (!isExprNode(expr)) continue
    const node = expr
    if (node.op !== '*' || !node.args || node.args.length !== 2) continue

    let numeric: number | undefined
    let varRef: string | undefined
    for (const a of node.args) {
      if (typeof a === 'number') {
        numeric = a
      } else if (typeof a === 'string') {
        varRef = a
      }
    }
    if (numeric === undefined || varRef === undefined) continue

    const src = variables[varRef]
    if (!src || !src.units) continue
    const srcUnits = src.units
    if (srcUnits === lhsUnits) continue

    let srcU: ParsedUnit
    let lhsU: ParsedUnit
    try {
      srcU = parseUnit(srcUnits)
      lhsU = parseUnit(lhsUnits)
    } catch {
      continue
    }
    if (!dimsEqual(srcU.dims, lhsU.dims)) continue
    if (isAffineTempUnit(srcUnits) || isAffineTempUnit(lhsUnits)) continue
    // Identical exact scales imply no conversion, so the coefficient is free;
    // otherwise the expected factor is formed EXACTLY and rounded once, so the
    // tolerance below only absorbs the literal's spelling (esm-spec §4.8.1).
    if (srcU.exact.equals(lhsU.exact)) continue

    const factor = srcU.exact.divide(lhsU.exact).toNumber()
    if (factor === 0) continue

    const tol = 1e-9 * Math.max(Math.abs(factor), 1)
    if (Math.abs(numeric - factor) <= tol) continue

    errors.push({
      path: `${modelPath}/variables/${pointerToken(vname)}`,
      code: ERROR_CODES.UNIT_INCONSISTENCY,
      message: 'Unit conversion factor is incorrect for specified unit transformation',
      details: {
        variable: vname,
        declared_units: lhsUnits,
        source_units: srcUnits,
        declared_factor: numeric,
        expected_factor: factor,
      },
    })
  }
  return errors
}

/**
 * Flag model variables where default_units is set and the conversion from
 * default_units to units is affine (e.g., degC → K) rather than a pure
 * scale factor. Affine unit conversions are not expressible as a simple
 * default value and must use an explicit expression instead.
 */
export function validateDefaultUnits(model: Model, modelPath: string): StructuralError[] {
  const errors: StructuralError[] = []
  if (!model.variables) return errors
  for (const [vname, vdef] of Object.entries(model.variables)) {
    const { units, default_units } = vdef
    if (!default_units || !units || default_units === units) continue
    if (isAffineTempUnit(default_units) || isAffineTempUnit(units)) {
      errors.push({
        path: `${modelPath}/variables/${pointerToken(vname)}`,
        code: ERROR_CODES.UNIT_INCONSISTENCY,
        message: `default_units '${default_units}' requires an affine conversion to/from '${units}'; use an expression instead of a scalar default`,
        details: { variable: vname, units, default_units },
      })
    }
  }
  return errors
}

// ---------------------------------------------------------------------------
// F-6 static `faq` semantics (RFC semiring-faq-unified-ir).
//
// Three checks decidable from the SINGLE document — no evaluation, solver, or
// other file. Each descends every expression position of a model
// (`forEachExpressionScope`), finds the `faq` nodes reachable inside, and
// reports at the CONTAINING EXPRESSION FIELD's JSON Pointer (`.../equations/i/
// lhs` or `/rhs`), the Phase-2 pointer convention, because that is where the
// shared corpus pins the finding.
// ---------------------------------------------------------------------------

/**
 * Every `faq` node reachable from `expr`, including nested ones (an
 * aggregate carried inside another aggregate's `expr`/`key` body). Descent is
 * the shared `forEachChild` full-child walk, so aggregates hidden in any
 * expression-bearing field are found; `ranges`/`join` are structural metadata,
 * not expression children, so the walker never mistakes their contents for
 * subexpressions.
 */
function collectAggregates(expr: Expression): ExpressionNode[] {
  const found: ExpressionNode[] = []
  const visit = (node: Expr): void => {
    if (!isExprNode(node)) return
    if (node.op === 'faq') found.push(node)
    forEachChild(node, visit)
  }
  visit(expr)
  return found
}

/**
 * The join-key columns of a `faq` — the index symbols named on either
 * side of every `join[k].on` pair. These are the columns whose VALUES must
 * compare equal, so their member types must be exact-equality types.
 */
function joinKeyColumns(agg: ExpressionNode): Set<string> {
  const cols = new Set<string>()
  const joins = agg.join
  if (!Array.isArray(joins)) return cols
  // A join clause is `oneOf: [{required:[on]}, {required:[overlap]}]`, which
  // json2ts renders as two bare index signatures, so `clause.on` arrives
  // untyped. Narrow it here rather than trusting the generated shape.
  for (const clause of joins as { on?: unknown }[]) {
    const on = clause?.on
    if (!Array.isArray(on)) continue
    for (const pair of on) {
      if (!Array.isArray(pair)) continue
      for (const col of pair) if (typeof col === 'string') cols.add(col)
    }
  }
  return cols
}

/**
 * The range an aggregate index symbol iterates, IF it is an index-set
 * reference `{ from: NAME }` (as opposed to a dense integer tuple). Returns the
 * referenced index-set NAME, else undefined.
 */
function rangeIndexSetName(range: unknown): string | undefined {
  if (range && typeof range === 'object' && !Array.isArray(range) && 'from' in range) {
    const from = (range as { from?: unknown }).from
    if (typeof from === 'string') return from
  }
  return undefined
}

/**
 * The first categorical `members` entry that cannot serve as a value-equality
 * join key: a NULL (unmatchable — a null key joins to nothing and nulls never
 * compare equal) or a FLOAT (a float repr is not portable across bindings, so
 * equality on it is not defined). Integers and strings are fine. Returns the
 * offending value and the reason, or undefined when every member is admissible.
 *
 * Handles both the plain-`number` and the tagged-`NumericLiteral` leaf shapes a
 * loaded document can carry: a value declared with a decimal point is a float
 * whatever its numeric value (`isFloatLit`), and a plain number that is not an
 * integer is a float too (`!Number.isInteger`).
 */
function invalidJoinKeyMember(
  members: readonly unknown[],
): { value: unknown; reason: 'null' | 'float' } | undefined {
  for (const member of members) {
    if (member === null) return { value: member, reason: 'null' }
    const value = numericValue(member)
    if (value !== undefined && (isFloatLit(member) || !Number.isInteger(value))) {
      return { value, reason: 'float' }
    }
  }
  return undefined
}

/**
 * F-6 check `join_key_invalid_type` (RFC §5.3 / §5.7 rule 1): a `faq`
 * whose value-equality `join` keys on a column drawn from a categorical index
 * set whose `members` contain a FLOAT or a NULL. Emitted once per offending
 * aggregate at its containing equation field.
 */
export function validateAggregateJoinKeys(
  model: Model,
  modelPath: string,
  esmFile: EsmFile,
): StructuralError[] {
  const errors: StructuralError[] = []
  const indexSets = esmFile.index_sets || {}
  forEachExpressionScope(model, modelPath, (scope) => {
    for (const site of scope) {
      for (const agg of collectAggregates(site.expr)) {
        const cols = joinKeyColumns(agg)
        if (cols.size === 0) continue
        const ranges = agg.ranges || {}
        for (const col of cols) {
          const setName = rangeIndexSetName(ranges[col])
          if (setName === undefined) continue
          const indexSet = indexSets[setName]
          if (!indexSet || indexSet.kind !== 'categorical' || !Array.isArray(indexSet.members)) {
            continue
          }
          const bad = invalidJoinKeyMember(indexSet.members)
          if (bad) {
            errors.push({
              path: site.path,
              code: ERROR_CODES.JOIN_KEY_INVALID_TYPE,
              message: `aggregate join key column "${col}" draws from categorical index set "${setName}" whose members include a ${bad.reason} (${JSON.stringify(bad.value)}); a value-equality join key must be an integer or string`,
              details: { column: col, index_set: setName, reason: bad.reason },
            })
            break // one finding per aggregate is enough
          }
        }
      }
    }
  })
  return errors
}

/**
 * The two static `join` SIDE checks of CONFORMANCE_SPEC §5.5.8, decidable from
 * this ONE document — the node's `ranges`, the declared variable shapes and the
 * clause itself are all here, so no evaluation, no runtime data and no other
 * file are needed. Both are stated about the DOCUMENT rather than about where
 * any one implementation happens to resolve a join, which is what lets all five
 * bindings pin the same fixtures (`tests/invalid/expected_errors.json`).
 *
 * - `join_syms_unknown_symbol` — a clause's `syms` entry that is not a key of
 *   the node's `ranges`. Unchecked, that side resolves to no symbol at all and
 *   RFC §5.3's degenerate-positional rule silently DROPS the pair: an ungated
 *   full product, reported as a number rather than as a failure.
 * - `join_side_ambiguous` — an `on` key for which the document does not
 *   determine a range symbol. The symbol comes from an index set — named
 *   outright, or the sole shape axis of the declared 1-D variable that names it
 *   — and if that set is drawn `{from}` by MORE THAN ONE of the node's ranges
 *   with no `syms` on the clause, the key does not say which. TWO candidates
 *   resolve by the default side assignment only for a DATA COLUMN: a key naming
 *   the index set can already say which side it means by naming the range
 *   symbol instead, so that spelling is ambiguous at two as well.
 *
 * - `join_key_kind` — an `on` key that names DIRECTLY a range drawing a RAGGED
 *   or DERIVED index set, by its loop symbol or by the index set's name. A
 *   ragged position repeats across parent rows and a derived position is not
 *   its member, so neither spelling has one agreed key value per position. A
 *   declared data column over such a range (a derived set's `member_factor`)
 *   compares its stored values and is not refused. Checked with or without
 *   `syms`.
 *
 * One finding per aggregate for each code.
 */
export function validateAggregateJoinSides(
  model: Model,
  modelPath: string,
  esmFile: EsmFile,
): StructuralError[] {
  const errors: StructuralError[] = []
  const indexSets = esmFile.index_sets || {}
  // A join key may name a DATA COLUMN, whose range symbol comes from its
  // declared 1-D shape.
  const varShapes = new Map<string, string[]>()
  for (const [name, v] of Object.entries(model.variables || {})) {
    const shape = (v as { shape?: unknown }).shape
    if (Array.isArray(shape) && shape.length === 1 && typeof shape[0] === 'string') {
      varShapes.set(name, shape as string[])
    }
  }
  forEachExpressionScope(model, modelPath, (scope) => {
    for (const site of scope) {
      for (const agg of collectAggregates(site.expr)) {
        const ranges = (agg.ranges || {}) as Record<string, unknown>
        const clauses = (agg as { join?: unknown }).join
        if (!Array.isArray(clauses) || Object.keys(ranges).length === 0) continue
        const setToSyms = new Map<string, string[]>()
        for (const [sym, range] of Object.entries(ranges)) {
          const setName = rangeIndexSetName(range)
          if (setName === undefined) continue
          const list = setToSyms.get(setName)
          if (list) list.push(sym)
          else setToSyms.set(setName, [sym])
        }
        for (const list of setToSyms.values()) list.sort()
        const declared = Object.keys(ranges).sort()

        const kindFinding = joinKeyKindFinding(clauses, ranges, setToSyms, indexSets)
        if (kindFinding) errors.push({ path: site.path, ...kindFinding })

        let done = false
        for (const clause of clauses) {
          if (done) break
          if (clause === null || typeof clause !== 'object' || Array.isArray(clause)) continue
          const c = clause as Record<string, unknown>
          if (c.syms !== undefined) {
            const list = Array.isArray(c.syms) ? c.syms : []
            for (const entry of list) {
              if (typeof entry === 'string' && entry in ranges) continue
              errors.push({
                path: site.path,
                code: ERROR_CODES.JOIN_SYMS_UNKNOWN_SYMBOL,
                message: `aggregate join \`syms\` names ${JSON.stringify(entry)}, which is not a range symbol of this aggregate; both entries must name one of its \`ranges\``,
                details: { join_syms_entry: entry, declared_ranges: declared },
              })
              done = true
              break
            }
            // An explicit `syms` answers every pair of this clause.
            continue
          }
          const on = Array.isArray(c.on) ? c.on : []
          for (const pair of on) {
            if (done) break
            if (!Array.isArray(pair) || pair.length !== 2) continue
            for (let i = 0; i < 2; i++) {
              const key = pair[i]
              if (typeof key !== 'string' || key in ranges) continue
              let setName: string | undefined
              let viaColumn = false
              if (setToSyms.has(key)) {
                setName = key
              } else {
                const shape = varShapes.get(key)
                if (!shape) continue
                setName = shape[0]
                viaColumn = true
              }
              const cands = setToSyms.get(setName)
              // One candidate: two distinct relations. Two: the default side
              // assignment, but only for a data column. Three or more: never.
              if (!cands || cands.length < 2 || (cands.length === 2 && viaColumn)) continue
              errors.push({
                path: site.path,
                code: ERROR_CODES.JOIN_SIDE_AMBIGUOUS,
                message: viaColumn
                  ? `aggregate join key column "${qualifiedName(site.path, key)}" lives on index set "${setName}", which ${cands.length} range symbols of this aggregate draw, so the document does not determine which one the key is read at; name the clause's two sides with \`syms\``
                  : `aggregate join key "${key}" names an index set that ${cands.length} range symbols of this aggregate draw; reference the range symbol directly, or name the clause's two sides with \`syms\``,
                details: {
                  join_key: key,
                  side: i === 0 ? 'left' : 'right',
                  index_set: setName,
                  candidate_range_symbols: cands,
                },
              })
              done = true
              break
            }
          }
        }
      }
    }
  })
  return errors
}

/** The first `join_key_kind` finding of one aggregate's clauses, if any. */
function joinKeyKindFinding(
  clauses: unknown[],
  ranges: Record<string, unknown>,
  setToSyms: Map<string, string[]>,
  indexSets: Record<string, { kind?: string }>,
): Omit<StructuralError, 'path'> | undefined {
  for (const clause of clauses) {
    if (clause === null || typeof clause !== 'object' || Array.isArray(clause)) continue
    const on = (clause as Record<string, unknown>).on
    for (const pair of Array.isArray(on) ? on : []) {
      if (!Array.isArray(pair) || pair.length !== 2) continue
      for (let i = 0; i < 2; i++) {
        const key = pair[i]
        if (typeof key !== 'string') continue
        let setName: string | undefined
        if (Object.hasOwn(ranges, key)) setName = rangeIndexSetName(ranges[key])
        else if (setToSyms.has(key)) setName = key
        const kind = setName === undefined ? undefined : indexSets[setName]?.kind
        if (kind !== 'ragged' && kind !== 'derived') continue
        return {
          code: ERROR_CODES.JOIN_KEY_KIND,
          message: `aggregate join key "${key}" is read at a range over ${kind} index set "${setName}", which has no agreed key value per position; write the equality as a filter (\`index(<member factor>, <symbol>) == <other symbol>\`) or key on a declared data column`,
          details: {
            join_key: key,
            side: i === 0 ? 'left' : 'right',
            index_set: setName,
            index_set_kind: kind,
          },
        }
      }
    }
  }
  return undefined
}

/**
 * F-6 check `undefined_index_set` (RFC §5.2): a `faq` `ranges` entry
 * `{ from: NAME }` whose NAME is not a key of the document-scoped `index_sets`
 * registry. No implicit interval is inferred, so a typo cannot silently become
 * an empty set. Emitted per offending aggregate field.
 *
 * Run only when the document DECLARES a registry. A document that declares none
 * is a §9.7.10 discretization-agnostic PDE leaf: its index sets arrive from a
 * discretization library injected into this component's scope by a composing
 * document, a subsystem-ref edge or an inline test (§6.6.6), so the effective
 * registry exists only in that per-run build and resolving `{ from: NAME }`
 * against the empty local registry would reject every conforming leaf. The
 * check is therefore deferred, mirroring §9.6.1, where
 * `operator_constraint_unknown_index_set` does not run for a library file
 * validated standalone; a name still unresolved once injection has run is
 * rejected by the evaluating bindings' resolvers (issue #185).
 */
export function validateAggregateIndexSets(
  model: Model,
  modelPath: string,
  esmFile: EsmFile,
): StructuralError[] {
  const errors: StructuralError[] = []
  const declared = new Set(Object.keys(esmFile.index_sets || {}))
  if (declared.size === 0) return errors
  forEachExpressionScope(model, modelPath, (scope) => {
    for (const site of scope) {
      for (const agg of collectAggregates(site.expr)) {
        const reported = new Set<string>() // one finding per (site, name)
        for (const range of Object.values(agg.ranges || {})) {
          const setName = rangeIndexSetName(range)
          if (setName === undefined || declared.has(setName) || reported.has(setName)) continue
          reported.add(setName)
          errors.push({
            path: site.path,
            code: ERROR_CODES.UNDEFINED_INDEX_SET,
            message: `aggregate range references index set "${setName}", which is not declared in the document index_sets registry`,
            details: { index_set: setName, declared: [...declared] },
          })
        }
      }
    }
  })
  return errors
}

/**
 * Body ops that make a `faq` a value-invention node. Over such a node a ragged
 * range binds the MEMBER `values[parent, k]` itself (esm-spec §4.3.1 "Ragged
 * ranges"), so its `values` gather is implicit rather than authored.
 */
const VALUE_INVENTION_BODY_OPS: ReadonlySet<string> = new Set(['distinct'])

/** A value-invention `faq`: `distinct: true` or a `distinct` body. */
function isValueInventionFaq(agg: ExpressionNode): boolean {
  if (agg.distinct === true) return true
  return isExprNode(agg.expr) && VALUE_INVENTION_BODY_OPS.has(agg.expr.op)
}

/**
 * Whether `expr` holds a surviving `apply_operator` reference
 * (esm-spec §9.6.4), whose body a static walk of this document cannot see.
 */
function containsTemplateReference(expr: unknown): boolean {
  if (!isExprNode(expr)) return false
  if (expr.op === 'apply_operator') return true
  let found = false
  forEachChild(expr, (child) => {
    if (!found && containsTemplateReference(child)) found = true
  })
  return found
}

/**
 * Check `ragged_values_not_gathered` (esm-spec §4.3.1 "Ragged ranges", issue
 * #259): a `faq` range over a declared `kind: "ragged"` index set binds the
 * POSITION k in 1..offsets[parent], never a member, so a body (`expr` /
 * `filter`) that never reads the set's `values` array reads positions where the
 * author meant members. One finding per such range.
 *
 * Not decided for a value-invention node, which binds the member itself, nor
 * for a body that still holds a template reference, which may do the gather out
 * of sight. A set the document does not declare is left to the build, as
 * `validateAggregateIndexSets` does.
 */
export function validateRaggedValuesGathered(
  model: Model,
  modelPath: string,
  esmFile: EsmFile,
): StructuralError[] {
  const errors: StructuralError[] = []
  const registry = (esmFile.index_sets || {}) as Record<
    string,
    { kind?: string; offsets?: string; values?: string }
  >
  if (!Object.values(registry).some((entry) => entry.kind === 'ragged')) return errors
  const owner = componentOf(modelPath)
  const variables = model.variables ?? {}
  const localName = (name: string) => {
    const local = name.startsWith(`${owner}.`) ? name.slice(owner.length + 1) : name
    return Object.hasOwn(variables, local) ? local : name
  }
  const aliases = observedDefinitions(model, { bareOnly: true })
  forEachExpressionScope(model, modelPath, (scope) => {
    for (const site of scope) {
      for (const agg of collectAggregates(site.expr)) {
        if (!agg.ranges || isValueInventionFaq(agg)) continue
        const body = [agg.expr, agg.filter].filter((part) => part !== undefined)
        if (body.some(containsTemplateReference)) continue
        const refs = new Set<string>()
        const pending: string[] = []
        const ranges = agg.ranges as Record<string, unknown>
        for (const part of body) {
          for (const ref of extractVariableReferences(part as Expression)) {
            if (!Object.hasOwn(ranges, ref)) pending.push(localName(ref))
          }
        }
        while (pending.length > 0) {
          const ref = pending.pop()!
          if (refs.has(ref)) continue
          refs.add(ref)
          const original = aliases.get(ref)
          if (typeof original === 'string') pending.push(localName(original))
        }
        for (const sym of Object.keys(ranges).sort()) {
          const setName = rangeIndexSetName(ranges[sym])
          if (setName === undefined) continue
          const entry = registry[setName]
          if (!entry || entry.kind !== 'ragged' || typeof entry.values !== 'string') continue
          const values = entry.values
          const localValues = localName(values)
          if (
            refs.has(localValues) ||
            (!values.includes('.') &&
              !Object.hasOwn(variables, localValues) &&
              [...refs].some((ref) => ref.endsWith(`.${values}`)))
          )
            continue
          const of = (ranges[sym] as { of?: unknown }).of
          const parent = Array.isArray(of) && of.length > 0 ? of.join(', ') : '<parent>'
          errors.push({
            path: site.path,
            code: ERROR_CODES.RAGGED_VALUES_NOT_GATHERED,
            message: `faq range "${sym}" iterates ragged index set "${setName}", so it binds the POSITION k in 1..${entry.offsets ?? 'offsets'}[${parent}], not a member; the body never reads the set's \`values\` array "${values}". Gather the member explicitly: index(${values}, ${parent}, ${sym})`,
            details: { range: sym, index_set: setName, values },
          })
        }
      }
    }
  })
  return errors
}

/**
 * Semirings under which `distinct: true` is a RELATIONAL / value-invention
 * aggregate (set semantics, index-set-producing). Only `bool_and_or` — the
 * relational specialization (RFC §5.1) — qualifies today; the check is written
 * against a set so a future boolean/relational semiring is covered without a
 * second edit.
 */
const RELATIONAL_SEMIRINGS: ReadonlySet<string> = new Set(['bool_and_or'])

/**
 * F-6 check `relational_node_in_continuous` (CONFORMANCE_SPEC §5.7 guard 2):
 * a relational / value-invention `faq` (`distinct: true` under a
 * relational semiring) whose `key`/`expr` reads a declared STATE variable. Such
 * a node's cadence class is CONTINUOUS (class = max over inputs; a state input
 * is CONTINUOUS), and relational work may not run on the per-step hot path.
 *
 * The positive control is `tests/valid/cadence/pure_topology.esm`: the same
 * `distinct` + `bool_and_or` primitives, but the `key` reads only CONST mesh
 * PARAMETERS (`face_lo`/`face_hi`), so no state variable is read and the node
 * folds at compile time — allowed.
 */
export function validateRelationalNodesInContinuous(
  model: Model,
  modelPath: string,
): StructuralError[] {
  const errors: StructuralError[] = []
  // The CONTINUOUS leaves, seeded through the §5.7.2 table rather than by
  // reading a declared type: ODE states and algebraic unknowns, the Brownian
  // parameters that are resampled every step, and any observed unknown whose
  // DEFINING EQUATION resolves continuous. The 0.x code tested
  // `variable.type === 'state'`, which 1.0.0 does not declare, and which never
  // saw the observed case at all.
  //
  // A model whose observed definitions contain a CYCLE has no cadence
  // assignment at all — the chain `V -> W -> V` has no base case, so `leaf`
  // raises rather than inventing one — and this check DECLINES to run there
  // instead of guessing at a class. Nothing is lost by declining:
  // `validateObservedCycles` reports the cycle itself as `observed_cycle` at
  // the model, naming the observeds on it (esm-spec §4.9.6, issue #181), which
  // is both a better diagnosis and the one the shared corpus pins.
  //
  // Catching here is what keeps that diagnosis reachable. `CadenceCycleError`
  // extends `EsmDiagnosticError` directly rather than `EsmMachineryError`, so
  // `loadErrorCode` has no arm for it: escaping this function, it reached the
  // orchestrator's generic catch and collapsed the ENTIRE document into one
  // `load_error` at the root path, discarding every other structural finding
  // including the cycle report. The seeder still throws — a caller outside
  // `validate()` asking for the cadence of a cyclic model deserves the
  // exception — it is only this validator, which has a named check standing
  // behind it, that absorbs it.
  let continuousNames: Set<string>
  try {
    const seeder = new CadenceSeeder(model)
    continuousNames = new Set(
      Object.keys(model.variables || {}).filter((name) => seeder.leaf(name) === 'continuous'),
    )
  } catch (error) {
    if (error instanceof CadenceCycleError) return errors
    throw error
  }
  if (continuousNames.size === 0) return errors

  forEachExpressionScope(model, modelPath, (scope) => {
    for (const site of scope) {
      for (const agg of collectAggregates(site.expr)) {
        if (agg.distinct !== true) continue
        const semiring = agg.semiring ?? 'sum_product'
        if (!RELATIONAL_SEMIRINGS.has(semiring)) continue

        // A state variable read in the `key` (the term whose distinct
        // values are enumerated) or the `expr` body makes the invented set
        // depend on the continuously-evolving state.
        const referenced = new Set<string>()
        for (const field of [agg.key, agg.expr]) {
          if (field === undefined) continue
          for (const ref of extractVariableReferences(field as Expression)) referenced.add(ref)
        }
        const stateRead = [...referenced].find((ref) => continuousNames.has(ref))
        if (stateRead !== undefined) {
          errors.push({
            path: site.path,
            code: ERROR_CODES.RELATIONAL_NODE_IN_CONTINUOUS,
            message: `relational aggregate (distinct under ${semiring}) reads state variable "${qualifiedName(site.path, stateRead)}", classing the value-invention node CONTINUOUS; relational work may not run on the per-step hot path`,
            details: { semiring, state_variable: stateRead },
          })
        }
      }
    }
  })
  return errors
}

// ---------------------------------------------------------------------------
// esm-spec §6.3.1 "What a left-hand side may name"
// ---------------------------------------------------------------------------

/** The variable a left-hand side names through its `faq` / `index` wrappers
 * and a time derivative (a parameter may have neither a definition nor
 * dynamics, esm-spec §6.3.1), or undefined — and undefined for an `ic` form,
 * which declares an initial value rather than the variable. */
function lhsBaseName(e: unknown): string | undefined {
  let cur: unknown = e
  for (;;) {
    if (typeof cur === 'string') return cur
    if (typeof cur !== 'object' || cur === null || !('op' in cur)) return undefined
    const n = cur as { op: string; args?: unknown[]; expr?: unknown; wrt?: string }
    if (n.op === 'faq') cur = n.expr
    else if (n.op === 'index' || (n.op === 'D' && (n.wrt === undefined || n.wrt === 't'))) {
      if (!n.args || n.args.length === 0) return undefined
      cur = n.args[0]
    } else return undefined
  }
}

/** The variable a left-hand side defines, looking through `D` and `ic` as
 * well as the addressing wrappers, for naming it in a message. */
function lhsDefinedName(e: unknown): string {
  let cur: unknown = e
  for (;;) {
    if (typeof cur === 'string') return cur
    if (typeof cur !== 'object' || cur === null || !('op' in cur)) return ''
    const n = cur as { op: string; args?: unknown[]; expr?: unknown }
    if (n.op === 'faq') cur = n.expr
    else if (n.op === 'index' || n.op === 'D' || n.op === 'ic') {
      if (!n.args || n.args.length === 0) return ''
      cur = n.args[0]
    } else return ''
  }
}

function lhsFreeSymbols(
  e: unknown,
  bound: Set<string>,
  declared: (name: string) => boolean,
  out: string[],
): void {
  if (typeof e !== 'object' || e === null || !('op' in e)) return
  const n = e as {
    op: string
    args?: unknown[]
    expr?: unknown
    output_idx?: unknown[]
    ranges?: Record<string, unknown>
  }
  if (n.op === 'faq') {
    const inner = new Set(bound)
    for (const x of n.output_idx ?? []) if (typeof x === 'string') inner.add(x)
    for (const k of Object.keys(n.ranges ?? {})) inner.add(k)
    lhsFreeSymbols(n.expr, inner, declared, out)
    for (const a of n.args ?? []) lhsFreeSymbols(a, inner, declared, out)
    return
  }
  if (n.op === 'index') {
    const args = n.args ?? []
    if (args.length === 0) return
    lhsFreeSymbols(args[0], bound, declared, out)
    for (const a of args.slice(1)) {
      if (typeof a === 'string') {
        if (!bound.has(a) && !declared(a)) out.push(a)
      } else lhsFreeSymbols(a, bound, declared, out)
    }
    return
  }
  for (const a of n.args ?? []) lhsFreeSymbols(a, bound, declared, out)
  if (n.expr !== undefined) lhsFreeSymbols(n.expr, bound, declared, out)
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
function rhsOutputIdx(lhs: unknown, rhs: unknown): Set<string> {
  const out = new Set<string>()
  if (typeof rhs !== 'object' || rhs === null || !('op' in rhs)) return out
  const n = rhs as { op: string; output_idx?: unknown[] }
  if (n.op !== 'faq' || !isBareIndex(lhs)) return out
  for (const x of n.output_idx ?? []) if (typeof x === 'string') out.add(x)
  return out
}

/** The declared type of `name` as a local variable, or as a scoped reference
 * into an inline subsystem (optionally led by the model's own name). */
function declaredTypeOf(model: Model, modelName: string, name: string): string | undefined {
  const local = (model.variables ?? {})[name]
  if (local) return String(local.type)
  let parts = name.split('.')
  if (parts.length > 1 && parts[0] === modelName) parts = parts.slice(1)
  if (parts.length < 2) return undefined
  let cur: Model = model
  for (const p of parts.slice(0, -1)) {
    const subs: NonNullable<Model['subsystems']> = cur.subsystems ?? {}
    const sub = subs[p]
    if (!sub || !isInlineModel(sub)) return undefined
    cur = sub
  }
  const v = (cur.variables ?? {})[parts[parts.length - 1]]
  return v ? String(v.type) : undefined
}

/**
 * esm-spec §6.3.1: an equation never defines a parameter
 * (`equation_defines_parameter`), and a string subscript on a left-hand side
 * must be bound by a `faq` there or, for the bare-index definition
 * `index(V, k) ~ faq{k}(…)`, by the right-hand side's `output_idx`
 * (`unbound_index_symbol`). Recurses into inline subsystems.
 */
export function validateLhsRules(
  model: Model,
  modelPath: string,
  modelName: string,
  esmFile: EsmFile,
): StructuralError[] {
  const errors: StructuralError[] = []
  const meta = new Set(
    Object.keys(
      (esmFile as unknown as { metaparameters?: Record<string, unknown> }).metaparameters ?? {},
    ),
  )
  const indep = independentVariableName(esmFile)
  const vars = model.variables ?? {}
  const declared = (name: string): boolean =>
    name === indep || name === 't' || meta.has(name) || name in vars
  const shown = (name: string): string => qualifiedReference(name, componentOf(modelPath), model)
  const equations = model.equations ?? []
  for (let i = 0; i < equations.length; i++) {
    const eq = equations[i] as { lhs: unknown; rhs: unknown }
    const path = `${modelPath}/equations/${i}/lhs`
    const base = lhsBaseName(eq.lhs)
    if (base !== undefined && declaredTypeOf(model, modelName, base) === 'parameter') {
      errors.push({
        path,
        code: ERROR_CODES.EQUATION_DEFINES_PARAMETER,
        message: `Equation ${i} defines '${shown(base)}', which is a parameter; an equation defines unknowns only`,
        details: { variable: base },
      })
    }
    const free: string[] = []
    lhsFreeSymbols(eq.lhs, rhsOutputIdx(eq.lhs, eq.rhs), declared, free)
    const defined = lhsDefinedName(eq.lhs)
    for (const sym of [...new Set(free)]) {
      errors.push({
        path,
        code: ERROR_CODES.UNBOUND_INDEX_SYMBOL,
        message: `Equation ${i} (defining '${shown(defined)}') subscripts its left-hand side with '${sym}', which no faq binds`,
        details: { symbol: sym, variable: defined },
      })
    }
  }
  const subsystems = model.subsystems ?? {}
  for (const name of Object.keys(subsystems).sort()) {
    const sub = subsystems[name]
    if (!sub || !isInlineModel(sub)) continue
    errors.push(
      ...validateLhsRules(
        sub as Model,
        `${modelPath}/subsystems/${pointerToken(name)}`,
        name,
        esmFile,
      ),
    )
  }
  return errors
}
