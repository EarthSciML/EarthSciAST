/**
 * Coupled System Flattening for the ESM format (esm-libraries-spec §4.7.5).
 *
 * Transforms a multi-system ESM file into a single unified flattened system:
 * every variable dot-namespaced by its owning component, every coupling rule
 * resolved INTO the equation set, and the registries a consumer needs
 * (`index_sets`, the merged `template_registry`) carried
 * along so the flattened form is self-describing.
 *
 * ## The canonical field set (esm-libraries-spec §4.7.5 step 4, `esm: 1.0.0`)
 *
 * Step 4's field table is a CROSS-BINDING CONTRACT, not a suggestion: the
 * canonical `snake_case` names transliterate to `camelCase` here per
 * API_SPEC.md §2, and the shared corpus `tests/conformance/flatten/cases.json`
 * (generated from the Python oracle) pins every field of it, INCLUDING ORDER.
 *
 * Three rules from that section drive shapes this module would otherwise get
 * wrong, and each cost a real defect before it was written down:
 *
 *  - **The parameter subsets partition `parameters`; they are not siblings of
 *    it.** esm-spec §6.3.1 says `brownian_parameters` / `discrete_parameters` /
 *    `sampled_parameters` / `constant_parameters` *partition the parameters*, so
 *    a `wiener`-updated entry appears in BOTH {@link FlattenedSystem.parameters}
 *    and {@link FlattenedSystem.brownianParameters}. This binding used to
 *    EXCLUDE it (under the old name `brownianVariables`), which made the
 *    parameter vector's LENGTH depend on whether the model happened to be
 *    stochastic and left the four sets partitioning nothing.
 *  - **`algebraicVariables` is a SUBSET of `stateVariables`.** `stateVariables`
 *    is the SOLVED-FOR VECTOR (an implementation axis), not §6.3.1's
 *    classification of the unknowns; a DAE solves for its algebraic unknowns, so
 *    they ride in the vector.
 *  - **`fieldIcs` and `initializationEquations` entries are REMOVED from
 *    `equations`.** An initial condition is a datum, not an equation of motion,
 *    and the other initialization equations hold at the start of the run only.
 *
 * ## Ordering is observable
 *
 * Every ordered map and list below is in DOCUMENT ORDER: components in the order
 * the file declares them (models first, then reaction systems), and within a
 * component the order it declares its variables; a coupling-merged entry keeps
 * the position of its first occurrence. A parameter vector is positional, so
 * lexicographic sorting or host-map iteration order is NON-CONFORMING. The
 * `name -> variable` maps are plain objects, whose string-key insertion order
 * JavaScript preserves.
 *
 * The Python binding (`pkg/earthsci-ast-py`) is the flatten oracle; this module
 * mirrors its semantics function for function.
 */

import type {
  AffectEquation,
  ContinuousEvent,
  CouplingEntry,
  DataSource,
  DataSourceBinding,
  DiscreteEvent,
  DiscreteEventTrigger,
  Domain,
  EsmFile,
  Equation,
  Expression,
  ExpressionNode,
  Model,
  ModelVariable,
  ReactionSystem,
} from './types.js'
import type { Distribution, ParameterUpdateSpec } from './types.js'
import { numericValue } from './numeric-literal.js'
import {
  expandCouplingImports,
  expandTransformReferences,
  type CouplingImportOptions,
} from './coupling-imports.js'
import {
  atLeftHandCell,
  boundLoopSymbols,
  inLeftHandFrame,
  leftHandLoopSymbols,
  mapChildren,
  unboundNames,
} from './expression.js'
import { explicitInitialCondition, icTarget, isInitializationEquation } from './initialization.js'
import { forEachComponent } from './traverse.js'
import {
  forEachParameterUpdate,
  paramToVarTargets,
  recordCount,
  recordShapeFindings,
} from './records-per-sample.js'
import {
  angleNormalizationFactor,
  checkElementDimensions,
  tryParseUnit,
  type ParsedUnit,
} from './units.js'
import { substitute } from './substitute.js'
import {
  bareApplication,
  carryTemplateOrigin,
  markBareApplication,
  templateOrigin,
} from './template-origin.js'
import {
  boundBy,
  freshLoops,
  isReduction,
  liftElementwiseApplications,
  producerAxes,
} from './elementwise-lift.js'
import { isElementwiseNode } from './op-registry.js'
import {
  cellsSet,
  checkBodyFrames,
  checkSetsInFrame,
  declaredFrame,
  equationFrame,
  ForeignSetError,
  InitialCoverage,
  mismatchDetails,
  mismatchMessage,
  namedAxes,
  placeInFrame,
  repeatedMessage,
  repeatedOutputIndices,
  scalarParameter,
  shapeMismatch,
} from './shape-cover.js'
import type { ValueFrame } from './shape-cover.js'
// The reaction lowering is the one `deriveOdes` uses (esm-libraries-spec §4.6.2).
import { lowerReactionsToEquations } from './reactions.js'
import {
  algebraicUnknowns,
  baseVariableName,
  brownianParameters as classifyBrownian,
  derivativeTarget,
  discreteParameters as classifyDiscrete,
  dottedTargets,
  isSubsystemRef,
  modelSubsystems,
  observedDefinitions,
  observedUnknowns,
  odeStates,
  systemKind as classifySystemKind,
  updateRules,
  type DottedTargets,
  type SystemKind,
} from './classification.js'
import { ERROR_CODES, EsmDiagnosticError } from './errors.js'
import { componentOf, pointerToken } from './json-pointer.js'
import { expressionNames, printMath } from './document/index.js'
import { mergedTemplateRegistry } from './flatten-template-registry.js'
import { resolveRhsTimeDerivatives } from './flatten-tendency.js'
import {
  INITIALIZATION_COORDINATE_NAMES,
  coupledTopLevelSystems,
  declarationKeyFindings,
  referenceScopeIndex,
  systemImplicitNames,
  validateReferenceIntegrity,
} from './validate/model-checks.js'
import { conflictingDerivativeSpecies } from './validate/coupling-checks.js'
import { validateReactionReferenceIntegrity } from './validate/reaction-checks.js'
import { validateVariableBounds } from './validate/bounds-checks.js'
import {
  PLACEHOLDER_VAR,
  instanceDeclaration,
  lhsDependentVar,
  namesRead,
  placeholderDependents,
} from './validate/placeholder-instances.js'
import {
  StateFrame,
  declaredAxes,
  inferredShapes,
  loopAxes,
  placeholderRank,
} from './placeholder-axes.js'
import type { StructuralError } from './validate/types.js'
import { inlineModelAt, validateDataSourceExpressions } from './validate/coupling-checks.js'
import {
  countDerivatives,
  declaresName,
  extractVariableReferences,
  qualifiedReference,
  writesArrayPart,
} from './validate/expr-utils.js'
import {
  checkCover,
  elementName,
  intervalSize,
  lhsWrite,
  regionName,
  sameCells,
  withOwnLoops,
  writesWholeVariable,
  type LhsWrite,
  type WrittenRegion,
} from './region-cover.js'
import {
  qualifiedTranslatePairs,
  unresolvedTranslateEndpoints,
} from './validate/coupling-checks.js'
import {
  contributionsOf,
  scaleContributions,
  withExpr,
  equationFrom,
  foldContributions,
  mapContributions,
  unionOrigins,
  type Contribution,
} from './flatten-contributions.js'

export type { Contribution, TermOrigin } from './flatten-contributions.js'

/** Options for {@link flatten}. Only needed when the file uses `coupling_import`. */
export type FlattenOptions = CouplingImportOptions

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/**
 * Base class for every error {@link flatten} raises. Mirrors Rust's
 * `FlattenError` and Python's `FlattenError` for cross-language error-name
 * parity.
 */
export class FlattenError extends EsmDiagnosticError {
  constructor(
    message: string,
    code: string = ERROR_CODES.FLATTEN_ERROR,
    details?: Record<string, unknown>,
  ) {
    super(code, message, details)
    this.name = 'FlattenError'
  }
}

/**
 * Two systems define non-additive equations for the same dependent variable —
 * the §4.7.5 over-determination check. Such a system is over-determined: one
 * contribution to `d[X]/dt` would silently shadow the other.
 */
export class ConflictingDerivativeError extends FlattenError {
  constructor(message: string) {
    super(message, ERROR_CODES.CONFLICTING_DERIVATIVE)
    this.name = 'ConflictingDerivativeError'
  }
}

/**
 * A `couple` connector equation with `transform: "multiplicative"` targets
 * something with no tendency to multiply.
 *
 * esm-spec §10.3 and esm-libraries-spec §4.7.2 define `multiplicative` against
 * the target's EXISTING ODE right-hand side. When `to` names a parameter, an
 * observed, an algebraic unknown, or an undefined name, there is no `D(to)` and
 * the operation has no meaning.
 *
 * Silently dropping the connector equation — what this binding did before — is
 * the one outcome a coupling mis-specification must not have: the document
 * declares a coupling and the flattened system carries no trace of it.
 *
 * `additive` is refused in the same situation, with
 * {@link CoupleAdditiveNoTendencyError}.
 */
export class CoupleMultiplicativeNoTendencyError extends FlattenError {
  constructor(message: string) {
    super(message, ERROR_CODES.COUPLE_MULTIPLICATIVE_NO_TENDENCY)
    this.name = 'CoupleMultiplicativeNoTendencyError'
  }
}

/**
 * A `couple` connector equation with `transform: "additive"` (or no transform)
 * targets something with no tendency to add to.
 *
 * esm-spec §10.3 and esm-libraries-spec §4.7.2 define `additive` against the
 * target's EXISTING ODE right-hand side, exactly as `multiplicative`: a
 * parameter, an observed, an algebraic unknown or an undefined name has no
 * `D(to)` to add to, and the term neither creates one nor is dropped.
 */
export class CoupleAdditiveNoTendencyError extends FlattenError {
  constructor(message: string) {
    super(message, ERROR_CODES.COUPLE_ADDITIVE_NO_TENDENCY)
    this.name = 'CoupleAdditiveNoTendencyError'
  }
}

/**
 * A `couple` connector equation with `transform: "replacement"` targets
 * something that is not algebraic.
 *
 * `replacement` replaces the algebraic value of `to` (esm-spec §10.3,
 * esm-libraries-spec §4.7.2). A target with a `D(to)` equation, a parameter, or
 * an undefined name has no algebraic value to replace, and one an implicit
 * equation mentions may already be determined by it.
 */
export class CoupleReplacementNotAlgebraicError extends FlattenError {
  constructor(message: string) {
    super(message, ERROR_CODES.COUPLE_REPLACEMENT_NOT_ALGEBRAIC)
    this.name = 'CoupleReplacementNotAlgebraicError'
  }
}

/**
 * An `operator_compose` entry merged NOTHING (esm-libraries-spec §4.7.1 step 5).
 *
 * Such an entry is indistinguishable from one that is not there: the operator
 * integrates a private, decoupled system from its own defaults, the other system
 * receives no contribution at all, and the only evidence is a state count one too
 * high. That is the one outcome a coupling mis-specification must not have, so it
 * is refused rather than reported.
 *
 * An operator that genuinely contributes only states of its own — a transport
 * operator whose single equation defines its own wind field, say — says so with
 * `require_match: false`, and is then permitted.
 */
export class OperatorComposeNoMergeError extends FlattenError {
  constructor(message: string) {
    super(message, ERROR_CODES.OPERATOR_COMPOSE_NO_MERGE)
    this.name = 'OperatorComposeNoMergeError'
  }
}

/**
 * An `operator_compose` entry declared `require_match: true` and one of
 * `systems[1]`'s equations found no equation of `systems[0]` to land on
 * (esm-libraries-spec §4.7.1 step 5).
 *
 * Step 5 otherwise preserves an unmatched equation unchanged, and a PARTIAL
 * shortfall is only a warning by default; `require_match` is the author's opt-in
 * to make it fatal. A PARTIAL match throws here — there is no "some is enough"
 * reading an author could rely on.
 */
export class OperatorComposeRequireMatchError extends FlattenError {
  constructor(message: string) {
    super(message, ERROR_CODES.OPERATOR_COMPOSE_REQUIRE_MATCH_UNMATCHED)
    this.name = 'OperatorComposeRequireMatchError'
  }
}

/**
 * The bare-name fallback would unify two STATE variables and the document has
 * not said which spelling survives (esm-libraries-spec §4.7.1 step 3).
 *
 * The fallback binds `A.x` to `B.x` on the strength of a shared local name alone.
 * When both are states, each carries its own INITIAL CONDITION, and the merge has
 * to delete one of them — so the choice decides which IC the flattened system
 * integrates from. Nothing in the document expresses that choice, and picking one
 * silently is how flipping the entry's `systems` order came to change the answer.
 *
 * A match where only ONE side is a state is NOT ambiguous: the other carries no
 * initial condition, so the state is the owner and the merge renames onto it.
 */
export class OperatorComposeAmbiguousBareNameError extends FlattenError {
  constructor(message: string) {
    super(message, ERROR_CODES.OPERATOR_COMPOSE_AMBIGUOUS_BARE_NAME)
    this.name = 'OperatorComposeAmbiguousBareNameError'
  }
}

/**
 * An operator model has an unknown that depends on `_var`, and a subsystem whose
 * key is the first segment of a matched state's name (esm-spec §6.4,
 * "Intermediate equations", point 3): a path below that key could mean the
 * subsystem or the instances' scope.
 */
export class PlaceholderScopeNameTakenError extends FlattenError {
  constructor(message: string) {
    super(message, ERROR_CODES.PLACEHOLDER_SCOPE_NAME_TAKEN)
    this.name = 'PlaceholderScopeNameTakenError'
  }
}

/**
 * A reference gives the authored name of an operator model's intermediate that
 * has several instances (esm-spec §6.4, "Intermediate equations", point 5).
 */
export class PlaceholderInstanceAmbiguousError extends FlattenError {
  constructor(message: string) {
    super(message, ERROR_CODES.PLACEHOLDER_INSTANCE_AMBIGUOUS)
    this.name = 'PlaceholderInstanceAmbiguousError'
  }
}

/**
 * A state an operator model is composed onto lacks an index set that the model's
 * `placeholder` declares (esm-spec §6.4, "Axes of `_var`").
 */
export class PlaceholderAxisMissingError extends FlattenError {
  constructor(operator: string, state: string, shape: readonly string[], missing: string) {
    super(
      `${ERROR_CODES.PLACEHOLDER_AXIS_MISSING}: the operator model '${operator}' declares ` +
        `\`_var\` over the index set '${missing}', which the state '${state}' of shape ` +
        `[${shape.join(', ')}] does not have (esm-spec §6.4).`,
      ERROR_CODES.PLACEHOLDER_AXIS_MISSING,
    )
    this.name = 'PlaceholderAxisMissingError'
  }
}

/**
 * An operator model composed onto several states has an unknown that depends on
 * `_var` and is no observed, or an event or update handler that reads or sets
 * an intermediate with several instances (esm-spec §6.4, "Intermediate
 * equations", point 7).
 */
export class PlaceholderUnknownNotRepeatedError extends FlattenError {
  constructor(message: string) {
    super(message, ERROR_CODES.PLACEHOLDER_UNKNOWN_NOT_REPEATED)
    this.name = 'PlaceholderUnknownNotRepeatedError'
  }
}

/**
 * An `identity`-transform `variable_map` bridges two variables whose declared,
 * non-empty units differ (esm-libraries-spec §4.7.6). `conversion_factor` and
 * `param_to_var` are exempt: the first declares the conversion explicitly, the
 * second does not imply unit equivalence at the mapping site.
 */
export class DomainUnitMismatchError extends FlattenError {
  constructor(message: string) {
    super(message, ERROR_CODES.DOMAIN_UNIT_MISMATCH)
    this.name = 'DomainUnitMismatchError'
  }
}

/**
 * A data-fed `variable_map` source's declared shape differs from its shaped
 * target's (esm-libraries-spec §4.7.3). The parameter that survives a
 * `param_to_var` or `conversion_factor` edge is the SOURCE's own declaration.
 * When the removed target is shaped, the rewritten equations index the source
 * the way the target was declared, so a source that declares a `shape` (`[]`, a
 * scalar buffer, included) must declare the target's, and a source that
 * declares none takes it, which requires every target it replaces to declare
 * the same one. Taking either shape silently would leave equations indexing a
 * parameter of the wrong rank or, with one source feeding two targets, make the
 * result depend on coupling order.
 *
 * Deliberately NOT re-exported from the package root (same policy as Python's
 * `VariableMapShapeConflictError`): `api-surface.json` is the cross-binding
 * record of what every binding exports. Callers catch {@link FlattenError}.
 * It carries the generic `flatten_error` code, not a new registry entry.
 */
export class VariableMapShapeConflictError extends FlattenError {
  constructor(message: string) {
    super(message)
    this.name = 'VariableMapShapeConflictError'
  }
}

/**
 * A variable or equation cannot be promoted onto the target grid — raised by the
 * §10.5 pointwise spatial lift when a species' operator makearrays yield no
 * full-rank interior-stencil gather.
 */
export class DimensionPromotionError extends FlattenError {
  constructor(message: string) {
    super(message, ERROR_CODES.DIMENSION_PROMOTION)
    this.name = 'DimensionPromotionError'
  }
}

// ---------------------------------------------------------------------------
// Data shapes
// ---------------------------------------------------------------------------

/**
 * The DERIVED role of a flattened variable (esm-spec §6.3.1) — never a declared
 * type, which from 1.0.0 is only `unknown` or `parameter`.
 *
 * - `state` — solved for and defined by no equation of its own: an ODE state or
 *   an algebraic unknown.
 * - `observed` — an unknown an equation DEFINES, at either LHS spelling. A
 *   scalar one is eliminable by inlining and appears in `observedVariables`
 *   alone; an arrayed one materializes into a buffer and appears in
 *   `stateVariables` too, keeping this role in both (esm-libraries-spec §4.7.5
 *   step 4: `stateVariables` is the solved-for vector, not a classification).
 * - `parameter` — a parameter of any cadence.
 * - `species` — a reaction-system state (a `state` that came from a species).
 */
export type FlattenedVariableRole = 'state' | 'parameter' | 'observed' | 'species'

/**
 * One variable of the flattened system, carrying the COMPLETE declared metadata
 * step 4 requires ("Full metadata, not names"): a consumer must be able to build
 * a solver problem from the flattened form alone, without re-reading the source
 * document.
 */
export interface FlattenedVariable {
  /** Dot-namespaced name, e.g. `"OU.theta"`. */
  name: string
  /** The DERIVED role — see {@link FlattenedVariableRole}. */
  type: FlattenedVariableRole
  units?: string
  /** For an unknown, its value at t=0; for a parameter, its constant value. */
  default?: number
  description?: string
  /** The namespaced prefix of the component that declared it. */
  sourceSystem?: string
  /** Ordered index-set names for an arrayed variable; absent means scalar. */
  shape?: string[]
  /**
   * The declared cadence machinery (parameters only), with its expression
   * slots — a `condition` / `crossing` `when` and the value `expression` —
   * namespaced like any other reference (§4.7.5 step 2).
   */
  update?: ParameterUpdateSpec
  /** The declared sampling law, carried verbatim (parameters only). */
  distribution?: Distribution
  /**
   * The declared lower bound (esm-spec §6.3.2). A number is carried unchanged.
   * A reference is rewritten by the renaming the component's equations get
   * (esm-libraries-spec §4.7.5 "Bounds follow the renaming"), so it is a
   * namespaced name, or the replacement expression of a scaled `variable_map`.
   */
  lb?: Expression
  /** The declared upper bound, carried like {@link FlattenedVariable.lb}. */
  ub?: Expression
}

/**
 * An insertion-ORDERED map from namespaced name to variable. Order is part of
 * the cross-binding contract (see the module doc); JavaScript preserves the
 * insertion order of string keys that do not look like array indices, which a
 * dot-namespaced variable name never does.
 */
export type FlattenedVariableMap = Record<string, FlattenedVariable>

/**
 * A data-fed PARAMETER lowered to a flattened array input (esm-spec §8.5).
 *
 * From 1.0.0 a data source is not a component: a model consumes one by declaring
 * a parameter whose `update` is `{kind: "data", source, from: {file_variable}}`.
 * The parameter IS the loaded field and owns the units; this descriptor is what
 * lets a simulator execute the source at its cadence and bind the resulting
 * array into the RHS as a read-only input.
 */
export interface LoaderField {
  /** The namespaced parameter symbol, e.g. `"Plume.wind"`. */
  name: string
  /** The owning component's namespaced prefix, e.g. `"Plume"`. */
  owner: string
  /** The `data_sources` key the parameter's `update` names. */
  subkey: string
  /** The source-file variable the binding names. */
  var: string
  /** The resolved `data_sources` entry (carries kind / source / temporal). */
  dataSource: DataSource
  /**
   * Source-seeded cadence (CONFORMANCE_SPEC §5.7.2): a source WITH a `temporal`
   * block is time-varying (`discrete`); one without is read once (`const`).
   */
  cadence: 'const' | 'discrete'
  /** The binding's declared `unit_conversion` (§8.5), when the document has one. */
  unitConversion?: Expression
  /**
   * The records per query time (esm-spec §8.5.1): 2 when the parameter's
   * record shape begins with a record axis (an `interval` index set carrying
   * `"records": true`), else 1. With 2 the field holds the record at or before
   * the query time and its successor, stacked along that first axis. The
   * deprecated `records_per_sample` fields are checked against it, never read.
   */
  recordsPerSample: 1 | 2
}

/**
 * A single equation of the flattened system, with dot-namespaced Expression
 * TREES.
 *
 * `lhs` / `rhs` are canonical Expression ASTs — what every other binding
 * carries and what the shared corpus pins. A caller that wants text calls
 * `printMath` on them.
 */
export interface FlattenedEquation {
  /** Dot-namespaced LHS, e.g. `D(Atmos.O3, t)` or a bare `Atmos.total`. */
  lhs: Expression
  /** Dot-namespaced RHS, with coupling contributions merged in. */
  rhs: Expression
  /**
   * The equation's SLOT OWNER: the component whose equation list it sits in,
   * which decides what a later `operator_compose` entry can see (§4.7.1 step 4).
   * It is not provenance — a composed equation has one slot owner and several
   * authors; {@link FlattenedEquation.contributions} records those.
   */
  sourceSystem: string
  /**
   * Per-term provenance (esm-libraries-spec §4.7.5): the ordered summands of the
   * right-hand side, each with the component or coupling entry that authored
   * it. The body (`rhs`, or the `faq` body when {@link FlattenedEquation.lifted})
   * is the LEFT fold of their expressions.
   */
  contributions: Contribution[]
  /**
   * True when the pointwise lift (esm-spec §10.5) wrapped the equation in an
   * `faq` over the grid; the contributions then sum to `rhs.expr`.
   */
  lifted?: boolean
}

/** Metadata describing the origin of the flattened system. */
export interface FlattenMetadata {
  /** Names of all top-level source systems, in document order. */
  sourceSystems: string[]
  /** Human-readable descriptions of every coupling rule, in array order. */
  couplingRules: string[]
  /** `operator_apply` entries, recorded as opaque runtime references. */
  operatorApplies: string[]
  /** `callback` entries, recorded as opaque runtime references. */
  callbacks: string[]
  /**
   * Every state spelling an `operator_compose` renaming match DELETED, mapped
   * onto the survivor it was folded into (issue #230).
   *
   * The flattener's own retarget reaches equation ASTs; this is the map a
   * CONSUMER that addresses a state by name needs — a `parameter_overrides` /
   * `initial_conditions` key, an output selection — to resolve a spelling the
   * merge moved out from under it. Empty for a document with no renaming merge,
   * which is the overwhelming majority.
   */
  mergedVariableRenames: Record<string, string>
  /**
   * Each intermediate of an operator model that depends on `_var`, by its
   * authored name, with its instances in the order of the matched states
   * (esm-spec §6.4). One with a single instance is also in
   * {@link mergedVariableRenames}: there the authored name names the instance.
   */
  placeholderInstances: Record<string, string[]>
}

/** A deferred `ic` equation (esm-spec §11.4.1): an initial condition, not dynamics. */
export interface FieldInitialCondition {
  /** The namespaced state the condition pins. */
  state: string
  /** The value at t=0. */
  expr: Expression
}

/**
 * A fully flattened representation of a coupled ESM system — the canonical
 * field set of esm-libraries-spec §4.7.5 step 4.
 *
 * WHICH unknowns are observed is {@link observedVariables}, and each one's
 * DEFINING EXPRESSION is its equation in {@link equations}, as an AST. A
 * coupling `variable_map` performs its substitution in place, so its effect is
 * visible in `equations` and `parameters` rather than in a side table.
 *
 * Python exposes a `variables` property (namespaced name -> role label); this
 * binding has no field of that name.
 */
export interface FlattenedSystem {
  /**
   * Always contains `"t"`. A spatial axis appears only while an UNDISCRETIZED
   * spatial differential still names it, so a discretized (array) system stays a
   * pure ODE.
   */
  independentVariables: string[]
  /**
   * The SOLVED-FOR VECTOR: every unknown the solver advances or solves for —
   * differential unknowns, PLUS {@link algebraicVariables}, PLUS any arrayed
   * observed that materializes into a buffer. NOT esm-spec §6.3.1's `odeStates`.
   */
  stateVariables: FlattenedVariableMap
  /** ALL parameters of every cadence, minus any promoted by `variable_map`. */
  parameters: FlattenedVariableMap
  /** Unknowns DEFINED by an equation naming them on its LHS (esm-spec §6.3.1). */
  observedVariables: FlattenedVariableMap
  /**
   * Unknowns CONSTRAINED only by an expression-LHS equation. A SUBSET of
   * {@link stateVariables} — a DAE solves for them.
   */
  algebraicVariables: FlattenedVariableMap
  /**
   * Parameters whose `update.kind` is `"wiener"` — the SDE noise sources. A
   * SUBSET of {@link parameters}, not a sibling bucket (esm-spec §6.3.1).
   */
  brownianParameters: FlattenedVariableMap
  /** Parameters carrying any OTHER `update`. A SUBSET of {@link parameters}. */
  discreteParameters: FlattenedVariableMap
  /**
   * The governing equations — dynamics and constraints — coupling applied,
   * dot-namespaced. Entries classified out into {@link fieldIcs} or
   * {@link initializationEquations} are REMOVED.
   */
  equations: FlattenedEquation[]
  /** Continuous events, dot-namespaced. */
  continuousEvents: ContinuousEvent[]
  /** Discrete events, dot-namespaced. */
  discreteEvents: DiscreteEvent[]
  /** The file's `domain` section, unchanged, or `null`. */
  domain: Domain | null
  /** Provenance metadata. */
  metadata: FlattenMetadata
  /**
   * Document-scoped index-set registry; required to interpret arrayed equations.
   * Includes any `_liftdim<d>_<extent>` interval the pointwise lift adds.
   */
  indexSets: Record<string, unknown>
  /**
   * The MERGED expression-template registry (esm-spec §9.6.4 rule 7, §10.7):
   * the union of the component registries with their bodies component-scoped
   * FIRST, deep-equal same-name entries deduplicated at first occurrence, and
   * non-deep-equal collisions renamed along the reference DAG.
   */
  templateRegistry: Record<string, unknown>
  /**
   * The explicit initial conditions (esm-spec §11.4.1, §11.4.3): `ic(u) ~ e` or
   * `e ~ ic(u)`, `e` mentioning no `ic`, as `(state, e)`; at most one per state.
   */
  fieldIcs: FieldInitialCondition[]
  /**
   * Every other initialization equation (esm 2.5.0, esm-spec §11.4.3: one that
   * mentions `ic`), in document order, namespaced and rewritten as `equations`
   * are (esm-libraries-spec §4.7.5 step 4). The equations of the initialization
   * system.
   */
  initializationEquations: FlattenedEquation[]
  /** Provider-served loaded fields the system consumes. */
  loaderFields: LoaderField[]
  /**
   * Post-lift grid shapes for arrayed states, e.g. `{ "Chemistry.O3": [4, 2] }`.
   * The state's `shape` names the index sets of these extents, each a key of
   * {@link indexSets} (esm-libraries-spec §4.7.5, "Pointwise lift: index sets").
   */
  liftedShapes: Record<string, number[]>
  /**
   * The system kind DERIVED from the FLATTENED system (esm-spec §6.3.1),
   * testing `brownianParameters` FIRST — which is exactly why that bucket must
   * survive flattening.
   */
  systemKind: SystemKind
}

// ---------------------------------------------------------------------------
// Expression helpers
// ---------------------------------------------------------------------------

/**
 * The canonical array-op set (Python `esm_types.ARRAY_OPS`, the `array` op
 * category). Used only to recognize an equation that may
 * legitimately define different index subsets of one state variable.
 */
const ARRAY_OPS: ReadonlySet<string> = new Set([
  'faq',
  'broadcast',
  'concat',
  'index',
  'makearray',
  'reshape',
  'transpose',
])

function isNode(e: unknown): e is ExpressionNode {
  return typeof e === 'object' && e !== null && typeof (e as { op?: unknown }).op === 'string'
}

function isNumberExpr(e: unknown): boolean {
  return numericValue(e as Expression) !== undefined
}

/** Pre-order walk over every node of an expression tree. */
function walkNodes(
  expr: Expression | undefined,
  visit: (node: ExpressionNode) => void,
  seen = new Set<ExpressionNode>(),
): void {
  if (!isNode(expr) || seen.has(expr)) return
  seen.add(expr)
  visit(expr)
  mapChildren(expr, (child) => {
    walkNodes(child as Expression, visit, seen)
    return child
  })
}

/**
 * Prefix the plain-string references a `join` clause carries
 * (CONFORMANCE_SPEC §5.5.6).
 *
 * A `join` names its references as STRINGS rather than child expressions — an
 * `on` key column, and an `overlap` clause's `src_env` / `tgt_env` envelope
 * factors — so the expression walker never sees them. They nonetheless resolve
 * against the same registry every other reference does, which after flattening
 * is the NAMESPACED registry.
 *
 * The gate is `locals` (the component's own declared names plus its subsystem
 * keys), which is what tells a model-local buffer from a document-scoped index
 * set or a loop symbol without needing an index-set registry. `binders` are THIS
 * node's own loop symbols and win over `locals`: an index symbol shadows any
 * coincident variable name, and prefixing a shadowed symbol makes it resolve to
 * nothing.
 */
function namespaceJoin(
  join: unknown[],
  binders: ReadonlySet<string>,
  prefix: string,
  locals: ReadonlySet<string>,
): unknown[] {
  const ns = (name: unknown): unknown => {
    if (typeof name !== 'string') return name
    if (binders.has(name)) return name
    if (name.includes('.')) {
      return locals.has(name.slice(0, name.indexOf('.'))) ? `${prefix}.${name}` : name
    }
    return locals.has(name) ? `${prefix}.${name}` : name
  }

  return join.map((clause) => {
    if (clause === null || typeof clause !== 'object' || Array.isArray(clause)) return clause
    const src = clause as Record<string, unknown>
    const next: Record<string, unknown> = { ...src }
    if (Array.isArray(src.on)) {
      next.on = src.on.map((pair) => (Array.isArray(pair) ? pair.map(ns) : pair))
    }
    const ov = src.overlap
    if (ov !== null && typeof ov === 'object' && !Array.isArray(ov)) {
      const nextOv: Record<string, unknown> = { ...(ov as Record<string, unknown>) }
      for (const side of ['src_env', 'tgt_env'] as const) {
        const factors = (ov as Record<string, unknown>)[side]
        if (Array.isArray(factors)) nextOv[side] = factors.map(ns)
      }
      next.overlap = nextOv
    }
    return next
  })
}

const NO_BOUND: ReadonlySet<string> = new Set()

/** True for a bare name the component does not declare. */
const isUndeclared = (e: unknown, locals: ReadonlySet<string>): e is string =>
  typeof e === 'string' && !e.includes('.') && !locals.has(e)

/**
 * The loop symbols of the operator `makearray` nodes in `expr`: the names their
 * values read in a subscript, which the pointwise lift binds later
 * (esm-libraries-spec §4.7.5 step 2). A name in `locals` is a variable, so it is
 * never one of these.
 */
function stencilLoops(expr: Expression, locals: ReadonlySet<string>): Set<string> {
  const names = new Set<string>()
  const add = (e: unknown): void => {
    if (isUndeclared(e, locals)) names.add(e)
  }
  walkNodes(expr, (node) => {
    if (node.op !== 'makearray' || (node as { output_idx?: unknown[] }).output_idx?.length) return
    walkNodes(node, (gather) => {
      if (gather.op !== 'index') return
      for (const subscript of gather.args?.slice(1) ?? []) {
        add(subscript)
        walkNodes(subscript, (n) => {
          mapChildren(n, (child) => {
            add(child)
            return child
          })
        })
      }
    })
  })
  return names
}

/**
 * Recursively prefix every variable reference in `expr` with `prefix.`.
 *
 * A bare reference (no dot) is prefixed. A dotted reference is normally left
 * alone (already fully namespaced), or skipped when it appears in `leaveAlone`
 * (independent vars like `t`, and the `_var` placeholder) — EXCEPT when its head
 * segment names a subsystem mounted on the component being namespaced. Such a
 * reference is subsystem-LOCAL and must be qualified with the owner, because the
 * bare "contains a dot ⇒ leave alone" rule cannot tell it from an absolute one.
 *
 * `bound` holds the loop symbols the enclosing nodes bind (esm-spec §4.3,
 * "Shadowing"). A bare bound name is the loop index and is left alone; a dotted
 * name is never a loop index, so its head is still checked against
 * `subsystemKeys`. Index-set names and loop symbols a node reads without
 * binding them stay as written too.
 */
function namespaceExpr(
  expr: Expression,
  prefix: string,
  leaveAlone: ReadonlySet<string>,
  subsystemKeys?: ReadonlySet<string>,
  locals?: ReadonlySet<string>,
  bound: ReadonlySet<string> = NO_BOUND,
  renames?: Record<string, string>,
): Expression {
  // The lift's loop goes around the whole expression, so a stencil's loop
  // symbol is one outside the stencil too.
  const loops = locals === undefined ? NO_BOUND : stencilLoops(expr, locals)
  const all = loops.size > 0 ? new Set([...bound, ...loops]) : bound
  return namespaceBound(expr, prefix, leaveAlone, subsystemKeys, locals, all, renames)
}

/** {@link namespaceExpr} below a node, where `bound` is complete. */
function namespaceBound(
  expr: Expression,
  prefix: string,
  leaveAlone: ReadonlySet<string>,
  subsystemKeys: ReadonlySet<string> | undefined,
  locals: ReadonlySet<string> | undefined,
  bound: ReadonlySet<string>,
  renames: Record<string, string> | undefined,
  scopes = new Map<string, Map<ExpressionNode, ExpressionNode>>(),
  scope = bound.size ? JSON.stringify([...bound].sort()) : '[]',
): Expression {
  if (expr === null || expr === undefined || isNumberExpr(expr)) return expr

  if (typeof expr === 'string') {
    if (leaveAlone.has(expr) || bound.has(expr)) return expr
    if (renames !== undefined) return renamed(renames, expr)
    if (expr.includes('.')) {
      const head = expr.slice(0, expr.indexOf('.'))
      if (!leaveAlone.has(head) && subsystemKeys?.has(head) === true) return `${prefix}.${expr}`
      return expr
    }
    return `${prefix}.${expr}`
  }

  if (isNode(expr)) {
    let memo = scopes.get(scope)
    if (!memo) scopes.set(scope, (memo = new Map()))
    const known = memo.get(expr)
    if (known) return known
    // A node's loop symbols — its `output_idx` entries, `ranges` keys and an
    // `integral`'s `var`, whatever its `op` — are local to its children and
    // must not be namespaced. They are binder NAMES, not child expressions, so
    // the only handling needed is adding them to `bound` for the children.
    const syms = boundLoopSymbols(expr)
    if (locals !== undefined && expr.op === 'faq') {
      // The index sets it lists in `args` (esm-libraries-spec §4.7.5 step 2).
      for (const a of expr.args ?? []) if (isUndeclared(a, locals)) syms.push(a)
    }
    const childBound = syms.length > 0 ? new Set([...bound, ...syms]) : bound
    const childScope = childBound === bound ? scope : JSON.stringify([...childBound].sort())
    let out = mapChildren(expr, (child) =>
      namespaceBound(
        child as Expression,
        prefix,
        leaveAlone,
        subsystemKeys,
        locals,
        childBound,
        renames,
        scopes,
        childScope,
      ),
    )
    const join = (expr as { join?: unknown }).join
    if (locals !== undefined && Array.isArray(join) && join.length > 0) {
      // THIS node's own binders, not `childBound` (which also holds enclosing
      // nodes'): a join column resolves against this node's own `ranges`.
      out = {
        ...out,
        join: namespaceJoin(join, new Set(boundLoopSymbols(expr)), prefix, locals),
      } as ExpressionNode
    }
    memo.set(expr, out)
    return out
  }

  return expr
}

/**
 * The `D` of a derivative equation's left-hand side `D(x)`, or of its per-cell
 * form `faq{k}(D(x[k]))`; `undefined` for any other left-hand side.
 */
function derivativeNode(lhs: Expression): ExpressionNode | undefined {
  if (!isNode(lhs)) return undefined
  if (lhs.op === 'faq') return derivativeNode((lhs as { expr: Expression }).expr)
  return lhs.op === 'D' ? (lhs as ExpressionNode) : undefined
}

/** True when `expr` contains any array-op node. */
function hasArrayOp(expr: Expression): boolean {
  let found = false
  walkNodes(expr, (node) => {
    if (ARRAY_OPS.has(node.op)) found = true
  })
  return found
}

/**
 * Harvest the spatial dimension labels named by an UNDISCRETIZED spatial
 * differential into `into`.
 *
 * Read STRUCTURALLY from every node's `dim` axis field (esm-spec §4.9.1), NOT
 * from a list of op names: an open-tier op (`integral`, a user op) carries no
 * spatial-detection privilege, and only an undiscretized node carries `dim`. A
 * discretized system has folded its spatial axes into array dimensions and yields
 * the empty set, so it stays a pure ODE.
 */
function spatialDimsInExpr(expr: Expression, into: Set<string>): void {
  walkNodes(expr, (node) => {
    const dim = (node as { dim?: unknown }).dim
    if (typeof dim === 'string' && dim !== '') into.add(dim)
    // `wrt` is the other axis-naming scalar field, and a differential taken with
    // respect to anything but time names a spatial axis exactly as `dim` does --
    // §4.7.6 step 2 names it as "`D` with `wrt !== "t"`". Scanning `dim` alone made `D(u,t) = k * D(u,x)`, the heat
    // equation, come out as a pure ODE.
    const wrt = (node as { wrt?: unknown }).wrt
    if (typeof wrt === 'string' && wrt !== '' && wrt !== 't') into.add(wrt)
  })
}

/** Multiply two expressions, normalizing the trivial `1 *` / `0 *` cases. */
function multiplyExprs(left: Expression, right: Expression): Expression {
  if (numericValue(left) === 1) return right
  if (numericValue(right) === 1) return left
  if (numericValue(left) === 0 || numericValue(right) === 0) return 0
  return { op: '*', args: [left, right] }
}

/** True when `name` occurs as a string leaf in a variable-reference position. */
function exprReferencesVar(expr: Expression, name: string): boolean {
  if (typeof expr === 'string') return expr === name
  if (!isNode(expr)) return false
  let found = false
  mapChildren(expr, (child) => {
    if (exprReferencesVar(child as Expression, name)) found = true
    return child
  })
  return found
}

/** True when any node in `expr` carries a non-empty `join`. */
function containsJoin(expr: Expression): boolean {
  let found = false
  walkNodes(expr, (node) => {
    const join = (node as { join?: unknown }).join
    if (Array.isArray(join) && join.length > 0) found = true
  })
  return found
}

/** `renames[name]`, own-property only, or `name` when nothing maps it. */
function renamed(renames: Record<string, string>, name: string): string {
  return Object.prototype.hasOwnProperty.call(renames, name) ? renames[name]! : name
}

/**
 * Apply a rename MAP to every plain-string `join` name — the join-side
 * companion of a rename that DELETES a variable (CONFORMANCE_SPEC §5.5.6).
 *
 * {@link substitute} walks expression CHILDREN, so it cannot see an `on` key
 * column or an `overlap`'s envelope factors: §4.7.5 step 2 namespaces those
 * strings like any other reference ({@link namespaceJoin}), so a rename has to
 * reach them like any other reference too, or the join keeps pointing at a
 * variable the flattened system no longer declares.
 *
 * Taken as a MAP rather than a single pair, because the same hazard reaches a
 * join from two directions: a `variable_map` deleting its consumer parameter
 * (one pair), and an `operator_compose` renaming match deleting a dependent
 * variable (a whole map, §4.7.1 step 4 / CONFORMANCE_SPEC §5.35).
 *
 * The {@link containsJoin} scan runs BEFORE the rebuild: almost no model carries
 * a join, and those must not pay a whole-tree copy on top of the substitution's.
 */
function renameJoinNames(expr: Expression, renames: Record<string, string>): Expression {
  if (Object.keys(renames).length === 0) return expr
  if (!isNode(expr) || !containsJoin(expr)) return expr
  return renameJoinNamesIn(expr, renames)
}

function renameJoinNamesIn(expr: Expression, renames: Record<string, string>): Expression {
  if (!isNode(expr)) return expr
  const ren = (name: unknown): unknown => (typeof name === 'string' ? renamed(renames, name) : name)
  const out = mapChildren(expr, (child) =>
    renameJoinNamesIn(child as Expression, renames),
  ) as ExpressionNode
  const join = (expr as { join?: unknown }).join
  if (!Array.isArray(join) || join.length === 0) return out
  const clauses = join.map((clause) => {
    if (clause === null || typeof clause !== 'object' || Array.isArray(clause)) return clause
    const src = clause as Record<string, unknown>
    const next: Record<string, unknown> = { ...src }
    if (Array.isArray(src.on)) {
      next.on = src.on.map((pair) => (Array.isArray(pair) ? pair.map(ren) : pair))
    }
    const ov = src.overlap
    if (ov !== null && typeof ov === 'object' && !Array.isArray(ov)) {
      const nextOv: Record<string, unknown> = { ...(ov as Record<string, unknown>) }
      for (const side of ['src_env', 'tgt_env'] as const) {
        const factors = (ov as Record<string, unknown>)[side]
        if (Array.isArray(factors)) nextOv[side] = factors.map(ren)
      }
      next.overlap = nextOv
    }
    return next
  })
  return { ...out, join: clauses } as ExpressionNode
}

/**
 * {@link substitute}, extended to a `join`'s plain STRINGS.
 *
 * This is the walker every merged-away retarget uses (§4.7.1 step 4).
 * `substitute` itself is left alone: it is the general binding-substitution
 * primitive, and a `join` string cannot hold the arbitrary EXPRESSION a binding
 * may supply. Mirrors Python `flatten.rename_names` and Julia
 * `coupling_apply.jl::_rename_variables`.
 */
function renameNames(expr: Expression, renames: Record<string, string>): Expression {
  if (Object.keys(renames).length === 0) return expr
  return renameJoinNames(substitute(expr, renames) as Expression, renames)
}

// A bare expansion is still an expression, even though its value is a string.
function isNamedTransform(entry: CouplingEntry, transform: unknown): boolean {
  return typeof transform === 'string' && !bareApplication(entry, 'transform')
}

// ---------------------------------------------------------------------------
// Coupling-rule descriptions
// ---------------------------------------------------------------------------

/**
 * Render a number the way Python's `str(float)` does, which is the spelling the
 * flatten corpus pins for a `translate` or `variable_map` conversion factor.
 *
 * The two runtimes agree on the DIGITS (both emit the shortest round-tripping
 * decimal) and disagree on the PRESENTATION: Python switches to exponent
 * notation outside `1e-4 <= |x| < 1e16` and pads the exponent to two digits,
 * where JavaScript switches outside `1e-6 <= |x| < 1e21` and pads not at all;
 * and Python writes an integer-valued float with a `.0` tail where JavaScript
 * writes a bare integer. So take JS's digits and re-present them under Python's
 * rules.
 *
 * A factor authored as a JSON INTEGER (`2` rather than `2.0`) is the one case
 * this cannot reproduce: the oracle sees a Python `int` and prints `2`, while
 * `JSON.parse` has already erased the distinction here. No fixture in the tree
 * spells a factor that way — every one carries a `.` or an `e`.
 */
function formatPythonFloat(value: number): string {
  if (Number.isNaN(value)) return 'nan'
  if (!Number.isFinite(value)) return value > 0 ? 'inf' : '-inf'
  if (Object.is(value, -0)) return '-0.0'
  const [mantissa, expPart] = value.toExponential().split('e')
  const exp = Number(expPart)
  if (exp >= -4 && exp < 16) {
    const significand = mantissa.replace('-', '').replace('.', '').length
    const out = value.toFixed(Math.max(significand - 1 - exp, 0))
    return out.includes('.') ? out : `${out}.0`
  }
  const sign = exp < 0 ? '-' : '+'
  return `${mantissa}e${sign}${String(Math.abs(exp)).padStart(2, '0')}`
}

/**
 * One `translate` entry's right-hand side, as the corpus spells it: a bare
 * target name, or `target*factor` when the entry is the object form carrying a
 * conversion factor. The endpoint is reported AS AUTHORED — this is provenance
 * metadata about the document, not about the matcher, so the qualification
 * {@link qualifiedTranslatePairs} applies before matching does not show here.
 */
function describeTranslateTarget(target: unknown): string {
  if (typeof target === 'string') return target
  if (target !== null && typeof target === 'object') {
    const rec = target as Record<string, unknown>
    const name = rec.to ?? rec.target ?? rec.var
    const label = typeof name === 'string' && name !== '' ? name : '?'
    const factor = rec.factor
    if (factor === undefined || factor === null) return label
    return `${label}*${typeof factor === 'number' ? formatPythonFloat(factor) : String(factor)}`
  }
  return String(target)
}

/**
 * The human-readable provenance string recorded in
 * {@link FlattenMetadata.couplingRules}. The spellings are the shared
 * cross-binding ones — the flatten corpus pins them.
 */
function describeCoupling(entry: CouplingEntry): string {
  const e = entry as unknown as Record<string, unknown>
  switch (entry.type) {
    case 'operator_compose': {
      const systems = (e.systems as string[]).join(' + ')
      let rule = `operator_compose(${systems})`
      const translate = e.translate as Record<string, unknown> | undefined
      if (translate !== undefined && Object.keys(translate).length > 0) {
        const pairs = Object.entries(translate).map(
          ([k, v]) => `${k}->${describeTranslateTarget(v)}`,
        )
        rule += ` [translate: ${pairs.join(', ')}]`
      }
      return rule
    }
    case 'couple':
      return `couple(${(e.systems as string[]).join(' <-> ')})`
    case 'variable_map': {
      // An expression transform (esm-spec §8.6/§10.4) is
      // reported by KIND rather than by body: the oracle renders its own typed
      // node's repr there, which no other binding can reproduce, and the tree
      // itself is already visible in `equations` as the target's definition.
      const transform = e.transform
      const shown = isNamedTransform(entry, transform) ? transform : 'expression'
      let rule = `variable_map(${String(e.from)} -> ${String(e.to)}, transform=${shown})`
      const factor = e.factor
      if (factor !== undefined && factor !== null) {
        rule += ` [factor=${typeof factor === 'number' ? formatPythonFloat(factor) : String(factor)}]`
      }
      return rule
    }
    case 'callback':
      return `callback(${String(e.callback_id)})`
    case 'event':
      return `event(${String(e.name || 'unnamed')}, ${String(e.event_type)})`
    default:
      // `operator_apply` is not in the 1.0.0 `CouplingEntry` union, but the
      // metadata slot for it is normative (step 4 records it as an opaque
      // runtime reference), so keep the spelling reachable.
      if ((entry as { type: string }).type === 'operator_apply') {
        return `operator_apply(${String(e.operator)})`
      }
      return `unknown(${String((entry as { type: string }).type)})`
  }
}

// ---------------------------------------------------------------------------
// Component / subsystem helpers
// ---------------------------------------------------------------------------

function reactionSubsystems(rs: ReactionSystem): Record<string, ReactionSystem> {
  const out: Record<string, ReactionSystem> = {}
  for (const [name, sub] of Object.entries(rs.subsystems ?? {})) {
    if (isSubsystemRef(sub)) continue
    if (sub === null || typeof sub !== 'object') continue
    out[name] = sub as ReactionSystem
  }
  return out
}

// ---------------------------------------------------------------------------
// Coupling preflight (esm-libraries-spec §4.7.6)
// ---------------------------------------------------------------------------

function lookupModelUnits(model: Model, name: string): string | undefined {
  const v = (model.variables ?? {})[name]
  if (v !== undefined) return v.units
  const dot = name.indexOf('.')
  if (dot === -1) return undefined
  const sub = modelSubsystems(model)[name.slice(0, dot)]
  return sub === undefined ? undefined : lookupModelUnits(sub, name.slice(dot + 1))
}

function lookupReactionUnits(rs: ReactionSystem, name: string): string | undefined {
  const sp = (rs.species ?? {})[name]
  if (sp !== undefined) return sp.units
  const p = (rs.parameters ?? {})[name]
  if (p !== undefined) return p.units
  const dot = name.indexOf('.')
  if (dot === -1) return undefined
  const sub = reactionSubsystems(rs)[name.slice(0, dot)]
  return sub === undefined ? undefined : lookupReactionUnits(sub, name.slice(dot + 1))
}

function lookupVariableUnits(file: EsmFile, qualified: string): string | undefined {
  // An instance has the authored declaration (esm-spec §6.4).
  const parts = (instanceDeclaration(qualified, file) ?? qualified).split('.')
  if (parts.length < 2) return undefined
  const root = parts[0]
  const tail = parts.slice(1).join('.')
  const model = (file.models ?? {})[root]
  if (model !== undefined && !isSubsystemRef(model)) return lookupModelUnits(model as Model, tail)
  const rs = (file.reaction_systems ?? {})[root]
  if (rs !== undefined && !isSubsystemRef(rs)) {
    return lookupReactionUnits(rs as ReactionSystem, tail)
  }
  return undefined
}

/**
 * Reject an `identity`-transform `variable_map` whose `from` / `to` carry
 * declared, non-empty, DIFFERENT units (esm-libraries-spec §4.7.6). Runs over the
 * EXPANDED coupling list, so imported edges are checked too.
 */
function checkVariableMapUnits(file: EsmFile, entries: CouplingEntry[]): void {
  for (const entry of entries) {
    if (entry.type !== 'variable_map') continue
    const e = entry as unknown as Record<string, unknown>
    if (e.transform !== 'identity' || !isNamedTransform(entry, e.transform)) continue
    const src = lookupVariableUnits(file, String(e.from ?? ''))
    const tgt = lookupVariableUnits(file, String(e.to ?? ''))
    if (src === undefined || tgt === undefined || src === '' || tgt === '' || src === tgt) continue
    throw new DomainUnitMismatchError(
      `variable '${String(e.from)}' has units '${src}' on source and '${tgt}' on target`,
    )
  }
}

// ---------------------------------------------------------------------------
// Per-component collection
// ---------------------------------------------------------------------------

/** One component's tables, before coupling and before the components are merged. */
interface ComponentSystem {
  name: string
  stateVars: FlattenedVariableMap
  parameters: FlattenedVariableMap
  observed: FlattenedVariableMap
  /** Every unknown, whichever map holds it, in declaration order. */
  declaredUnknowns: string[]
  equations: FlattenedEquation[]
  loaderFields: LoaderField[]
}

function newComponent(name: string): ComponentSystem {
  return {
    name,
    stateVars: {},
    parameters: {},
    observed: {},
    declaredUnknowns: [],
    equations: [],
    loaderFields: [],
  }
}

/**
 * Fold `other`'s tables into `target` — last-writer-wins for the variable maps
 * (a re-inserted key keeps its ORIGINAL position, which is what document order
 * requires), order-preserving append for equations and loader fields.
 */
function mergeComponent(target: ComponentSystem, other: ComponentSystem): void {
  Object.assign(target.stateVars, other.stateVars)
  Object.assign(target.parameters, other.parameters)
  Object.assign(target.observed, other.observed)
  target.declaredUnknowns.push(...other.declaredUnknowns)
  target.equations.push(...other.equations)
  target.loaderFields.push(...other.loaderFields)
}

/** `_var` is a placeholder expanded by `operator_compose`; never namespace it. */
const LEAVE_ALONE: ReadonlySet<string> = new Set(['t', PLACEHOLDER_VAR])

/**
 * Namespace an equation's left-hand side. In a bare-index definition
 * `index(V, k…) ~ faq{k…}(…)` the right-hand side's `output_idx` binds the
 * subscripts (esm-spec §6.3.1), so they are loop symbols and stay as written;
 * `V` is a variable whatever its name.
 */
function namespaceLhs(
  lhs: Expression,
  rhs: Expression,
  namespace: (expr: Expression, bound?: ReadonlySet<string>) => Expression,
): Expression {
  if (!isNode(lhs) || lhs.op !== 'index' || !lhs.args?.length) return namespace(lhs)
  const outputIdx =
    isNode(rhs) && rhs.op === 'faq' ? (rhs as { output_idx?: unknown[] }).output_idx : undefined
  const bound = new Set(outputIdx?.filter((s): s is string => typeof s === 'string'))
  const [operand, ...subscripts] = lhs.args as Expression[]
  return {
    ...lhs,
    args: [
      namespaceLhs(operand!, rhs, namespace),
      ...subscripts.map((subscript) => namespace(subscript, bound)),
    ],
  } as ExpressionNode
}

/**
 * The coordinate names in scope in every equation of the document (esm-spec
 * §4.9.1): (i) each key of `index_sets` and (ii) each axis a node names.
 */
function documentCoordinates(file: EsmFile): ReadonlySet<string> {
  const names = new Set(Object.keys(file.index_sets ?? {}))
  const collect = (equations: Equation[] | undefined): void => {
    for (const eq of equations ?? []) {
      spatialDimsInExpr(eq.lhs, names)
      spatialDimsInExpr(eq.rhs, names)
    }
  }
  const model = (m: Model): void => {
    collect(m.equations)
    Object.values(modelSubsystems(m)).forEach(model)
  }
  const reactions = (rs: ReactionSystem): void => {
    collect(rs.constraint_equations)
    Object.values(reactionSubsystems(rs)).forEach(reactions)
  }
  for (const m of Object.values(file.models ?? {})) if (!isSubsystemRef(m)) model(m as Model)
  for (const rs of Object.values(file.reaction_systems ?? {})) {
    if (!isSubsystemRef(rs)) reactions(rs as ReactionSystem)
  }
  return names
}

/**
 * Namespace both sides of each equation and append it to `component`. A
 * coordinate stays as written (esm-spec §4.9.1): a name of `coordinates`, or in
 * an initialization equation a conventional one, that the component does not
 * declare.
 */
function namespaceEquations(
  equations: Equation[],
  component: ComponentSystem,
  prefix: string,
  coordinates: ReadonlySet<string>,
  subsystemKeys?: ReadonlySet<string>,
  locals?: ReadonlySet<string>,
): void {
  const undeclared = [...coordinates].filter((name) => locals?.has(name) !== true)
  const ordinary = new Set([...LEAVE_ALONE, ...undeclared])
  const initialization = new Set([
    ...ordinary,
    ...[...INITIALIZATION_COORDINATE_NAMES].filter((name) => locals?.has(name) !== true),
  ])
  for (const eq of equations) {
    const leaveAlone = isInitializationEquation(eq) ? initialization : ordinary
    const namespace = (expr: Expression, bound?: ReadonlySet<string>): Expression =>
      namespaceExpr(expr, prefix, leaveAlone, subsystemKeys, locals, bound)
    // A right-hand side that reads the loops of an indexed left-hand side
    // `faq{k}(y[k])` is written out in them (esm-libraries-spec §4.7.5 step 2),
    // so that a later step may move it to another equation.
    const lhs = namespaceLhs(eq.lhs, eq.rhs, namespace)
    const rhs = inLeftHandFrame(lhs, namespace(eq.rhs, new Set(leftHandLoopSymbols(eq.lhs))))
    // In its own loops a bare name is no longer the whole right-hand side.
    const applied = typeof rhs === 'string' ? bareApplication(eq, 'rhs') : undefined
    const equation = {
      lhs,
      rhs,
      sourceSystem: prefix,
      // §4.7.5 steps 1-2: one contribution, authored by this component (a
      // reaction system's derived ODEs included). `prefix` is the full dotted
      // path, so it is both the slot owner and the origin.
      contributions: [
        markBareApplication({ expr: rhs, origins: [{ component: prefix }] }, 'expr', applied),
      ],
    }
    markBareApplication(equation, 'lhs', bareApplication(eq, 'lhs'))
    component.equations.push(markBareApplication(equation, 'rhs', applied))
  }
}

/**
 * Every data-fed parameter of one component, as a {@link LoaderField}
 * (esm-spec §8.5), in declaration order. `variables` is a model's variables or
 * a reaction system's parameters; both count (esm-libraries-spec §4.7.5 step 4).
 * Cadence follows the SOURCE, not the parameter's own declaration.
 */
function dataSourceFields(
  variables: Record<string, ModelVariable>,
  fullPrefix: string,
  dataSources: Record<string, DataSource>,
): LoaderField[] {
  const fields: LoaderField[] = []
  for (const [varName, variable] of Object.entries(variables)) {
    if (variable.type !== 'parameter' || variable.update === undefined) continue
    for (const rule of updateRules(variable.update)) {
      if (rule.kind !== 'data') continue
      const binding = (
        rule as {
          from?: { file_variable: string; unit_conversion?: Expression }
        }
      ).from
      if (binding === undefined) continue
      const sourceKey = (rule as { source: string }).source
      const source = dataSources[sourceKey]
      if (source === undefined) continue
      const field: LoaderField = {
        name: `${fullPrefix}.${varName}`,
        owner: fullPrefix,
        subkey: sourceKey,
        var: binding.file_variable,
        dataSource: source,
        cadence: (source as { temporal?: unknown }).temporal !== undefined ? 'discrete' : 'const',
        // Set from the record shape by `setLoaderRecordCounts`, once the
        // coupling (and so every `param_to_var` target) is known.
        recordsPerSample: 1,
      }
      if (binding.unit_conversion !== undefined) field.unitConversion = binding.unit_conversion
      fields.push(field)
    }
  }
  return fields
}

/**
 * The slots of an `update` rule itself that hold an EXPRESSION, and so name
 * variables: `when` (the `condition` / `crossing` trigger) and `expression`
 * (the value form). The `unit_conversion` of a `from` binding is one more.
 * `source`, `hook` and `handler` name a data source, a remesh hook or a
 * registered function — different namespaces, left alone.
 */
const UPDATE_EXPRESSION_KEYS = ['when', 'expression'] as const

/**
 * Rewrite the expression-bearing slots of a variable's `update` rules through
 * `rewrite`, preserving the single-rule / array form (a one-element array is
 * invalid, §6.3.2). Returns `spec` itself when nothing changed, so a document
 * with no update rules allocates nothing.
 *
 * `rewrite` is given, with a `unit_conversion`, the binding's file variable: in
 * it that name is the incoming data, not a variable of the component.
 */
function mapUpdateExpressions(
  spec: ParameterUpdateSpec,
  rewrite: (expr: Expression, fileVariable?: string) => Expression,
): ParameterUpdateSpec {
  let changed = false
  const out = updateRules(spec).map((rule) => {
    const src = rule as unknown as Record<string, unknown>
    const next: Record<string, unknown> = { ...src }
    for (const key of UPDATE_EXPRESSION_KEYS) {
      const value = src[key]
      if (value === undefined || value === null) continue
      const rewritten = rewrite(value as Expression)
      if (rewritten !== value) {
        next[key] = rewritten
        changed = true
      }
    }
    const from = src.from as DataSourceBinding | undefined
    const conversion = from?.unit_conversion as Expression | undefined
    if (from !== undefined && conversion !== undefined) {
      const rewritten = rewrite(conversion, from.file_variable)
      if (rewritten !== conversion) {
        next.from = { ...from, unit_conversion: rewritten }
        changed = true
      }
    }
    return next
  })
  if (!changed) return spec
  return (Array.isArray(spec) ? out : out[0]) as unknown as ParameterUpdateSpec
}

/**
 * Namespace a variable's `update` rules at COLLECTION (§4.7.5 step 2).
 *
 * Their free names are ordinary references in the declaring component's scope,
 * so they namespace exactly like an equation side. Julia's
 * `namespacing.jl::_namespace_variable_update` has always done this; carrying
 * them bare leaves the names beyond the reach of every later rewrite that keys
 * on the namespaced form — including §4.7.1 step 4's merged-away retarget.
 */
function namespaceVariableUpdate(
  spec: ParameterUpdateSpec,
  prefix: string,
  subsystemKeys: ReadonlySet<string> | undefined,
  locals: ReadonlySet<string> | undefined,
): ParameterUpdateSpec {
  return mapUpdateExpressions(spec, (expr, fileVariable) => {
    const bound = fileVariable === undefined ? NO_BOUND : new Set([fileVariable])
    return namespaceExpr(expr, prefix, LEAVE_ALONE, subsystemKeys, locals, bound)
  })
}

function flattenedVariableOf(
  namespaced: string,
  role: FlattenedVariableRole,
  variable: ModelVariable,
  sourceSystem: string,
  updateScope?: { subsystemKeys: ReadonlySet<string>; locals: ReadonlySet<string> },
): FlattenedVariable {
  const out: FlattenedVariable = { name: namespaced, type: role, sourceSystem }
  if (variable.units !== undefined) out.units = variable.units
  if (variable.default !== undefined) out.default = variable.default
  if (variable.description !== undefined) out.description = variable.description
  if (variable.shape !== undefined) out.shape = [...variable.shape]
  if (variable.update !== undefined) {
    out.update =
      updateScope === undefined
        ? variable.update
        : namespaceVariableUpdate(
            variable.update,
            sourceSystem,
            updateScope.subsystemKeys,
            updateScope.locals,
          )
  }
  if (variable.distribution !== undefined) out.distribution = variable.distribution
  // A reference bound is a variable reference held as a string, so it is
  // namespaced exactly like an equation side (esm-libraries-spec §4.7.5,
  // "Bounds follow the renaming"); a number passes through untouched.
  for (const side of ['lb', 'ub'] as const) {
    const bound = variable[side]
    if (bound === undefined) continue
    out[side] = namespaceExpr(
      bound,
      sourceSystem,
      LEAVE_ALONE,
      updateScope?.subsystemKeys,
      updateScope?.locals,
    )
  }
  return out
}

/**
 * Refuse a reference that resolves nowhere, at any depth of inline subsystems,
 * in a component's equations, a reaction system's rates and constraint
 * equations, a model's variables' `update` rules (`when`,
 * `expression`, `from.unit_conversion`) or its variables' bounds (`lb`/`ub`, a
 * reference or an expression) (esm-spec §4.6 "References inside a component",
 * §6.3.2): namespacing would otherwise turn it into a name nothing declares
 * (`A.S.zzz`), and the flattened system would read it as an undefined symbol.
 *
 * The findings are exactly `validate`'s, so the two agree. A bare name in an
 * equation or update rule may be what reference integrity allows — the
 * component's variables, index sets, the implicit coordinates, binder symbols,
 * callback-injected names, and in a coupled model the document-wide names and
 * `_var`; a bound and a `unit_conversion` are read strictly in the declaring
 * component. Bare and dotted names that resolve nowhere are refused with
 * the code `validate` gives them.
 */
function checkUndefinedReferences(file: EsmFile, couplingEntries: readonly unknown[]): void {
  // Coupled as `validate` reads it, over the `coupling_import`-expanded entries.
  const coupled = coupledTopLevelSystems({ ...file, coupling: couplingEntries } as EsmFile)
  const equationSite = /\/equations\/(\d+)\/(lhs|rhs)$/
  const findings: StructuralError[] = []
  const scopeIndex = referenceScopeIndex(file)
  const visit = (model: Model, name: string, path: string, isCoupled: boolean): void => {
    for (const e of validateReferenceIntegrity(model, path, file, name, isCoupled, {
      scopeIndex,
      equationsAndUpdatesOnly: true,
    })) {
      // The collector already reports local-head equation failures with the
      // component and equation index used by the flatten diagnostic.
      const reference = (e.details as { variable?: string }).variable
      if (
        e.code === ERROR_CODES.UNRESOLVED_SCOPED_REF &&
        equationSite.test(e.path) &&
        reference !== undefined &&
        Object.hasOwn(model.subsystems ?? {}, reference.split('.')[0]!)
      ) {
        continue
      }
      findings.push(e)
    }
    for (const [subName, sub] of Object.entries(model.subsystems ?? {})) {
      if (!('ref' in sub))
        visit(sub, subName, `${path}/subsystems/${pointerToken(subName)}`, isCoupled)
    }
  }
  for (const [name, model] of Object.entries(file.models ?? {})) {
    if (!('ref' in model)) visit(model, name, `/models/${pointerToken(name)}`, coupled.has(name))
  }
  const visitSystem = (
    system: ReactionSystem,
    path: string,
    implicit: ReadonlySet<string>,
  ): void => {
    findings.push(...validateReactionReferenceIntegrity(system, path, file, implicit, true))
    for (const [subName, sub] of Object.entries(system.subsystems ?? {})) {
      if (!('ref' in sub)) visitSystem(sub, `${path}/subsystems/${pointerToken(subName)}`, implicit)
    }
  }
  for (const [name, system] of Object.entries(file.reaction_systems ?? {})) {
    if ('ref' in system) continue
    visitSystem(system, `/reaction_systems/${pointerToken(name)}`, systemImplicitNames(file, name))
  }
  for (const e of [
    ...validateDataSourceExpressions(file),
    ...validateVariableBounds(file, { resolutionOnly: true }),
  ]) {
    if (UNRESOLVED.has(e.code)) findings.push(e)
  }
  const finding = findings[0]
  if (finding === undefined) return
  const details = finding.details as { variable?: string; reference?: string }
  const variable = details.variable ?? details.reference
  // A scoped reference is quoted as written; its spelling is the defect.
  const component = componentOf(finding.path)
  const model = inlineModelAt(file, component)
  const shown =
    finding.code === ERROR_CODES.UNDEFINED_VARIABLE && variable !== undefined && model !== undefined
      ? qualifiedReference(variable, component, model)
      : variable !== undefined && !variable.includes('.') && component !== ''
        ? `${component}.${variable}`
        : variable
  const equation = equationSite.exec(finding.path)
  throw new FlattenError(
    `${finding.path}: '${shown}' does not resolve in the component that carries it ` +
      `(esm-spec §4.6, §6.3.2)`,
    finding.code,
    {
      variable,
      ...(equation === null ? {} : { equation_index: Number(equation[1]) }),
      path: finding.path,
    },
  )
}

/** The `validate` codes of a reference that resolves nowhere. */
const UNRESOLVED: ReadonlySet<string> = new Set([
  ERROR_CODES.UNDEFINED_VARIABLE,
  ERROR_CODES.UNDEFINED_PARAMETER,
  ERROR_CODES.UNRESOLVED_SCOPED_REF,
])

/**
 * Refuse a dotted reference in `model`'s equations whose first segment is one of
 * its own subsystem keys and whose rest that subsystem does not declare
 * (esm-spec §4.6 "References inside a component", Q-132). Namespacing reads such
 * a reference below the model, so it would otherwise flatten to a name nothing
 * declares; it never falls back to the top level.
 */
function checkLocalHeadReferences(
  model: Model,
  fullPrefix: string,
  subKeys: ReadonlySet<string>,
): void {
  if (subKeys.size === 0) return
  for (const [index, eq] of (model.equations ?? []).entries()) {
    for (const [side, expr] of [
      ['lhs', eq.lhs],
      ['rhs', eq.rhs],
    ] as const) {
      for (const ref of extractVariableReferences(expr)) {
        const [head, ...path] = ref.split('.')
        if (path.length === 0 || !subKeys.has(head!)) continue
        const name = path.pop()!
        if (declaresName(model.subsystems![head!]!, path, name)) continue
        const dot = head!.length
        throw new FlattenError(
          `${fullPrefix} equation ${index} ${side}: scoped reference '${ref}' cannot be resolved: ` +
            `'${ref.slice(0, dot)}' is a subsystem of '${fullPrefix}', which declares no ` +
            `'${ref.slice(dot + 1)}' (esm-spec §4.6)`,
          ERROR_CODES.UNRESOLVED_SCOPED_REF,
          { variable: ref, component: fullPrefix, equation_index: index },
        )
      }
    }
  }
}

/** Collect a Model (recursively, including subsystems) into a {@link ComponentSystem}. */
function collectModel(
  model: Model,
  fullPrefix: string,
  dataSources: Record<string, DataSource>,
  coordinates: ReadonlySet<string>,
  dotted: DottedTargets,
): ComponentSystem {
  const component = newComponent(fullPrefix)

  // The role comes from the §6.3.1 classification, NOT from a declared type,
  // and the two maps it fills are NOT a partition (esm-libraries-spec §4.7.5
  // step 4). `observedVariables` is the classification — every unknown an
  // equation DEFINES, at either LHS spelling — while `stateVariables` is the
  // solved-for vector. An ODE state and an algebraic unknown are solved for and
  // defined by no equation of their own, so they are in `stateVars` alone; an
  // INLINEABLE observed (the strict bare-variable LHS) is eliminated by
  // substitution and contributes no buffer, so it is in `observed` alone; and an
  // ARRAYED definition (`y[i] ~ f(i)`) is in BOTH — §6.3.1 makes it observed,
  // and it materializes into a buffer its consumers index rather than being
  // inlined, so the solver must allocate it.
  const observed = new Set(observedUnknowns(model))
  const inlined = new Set(observedDefinitions(model, { bareOnly: true }).keys())
  const states = new Set(odeStates(model))
  for (const name of Object.keys(model.variables ?? {})) {
    const full = `${fullPrefix}.${name}`
    if (dotted.differentiated.has(full)) observed.delete(name)
    else if (dotted.defined.has(full) && !states.has(name)) {
      observed.add(name)
      if (dotted.bare.has(full)) inlined.add(name)
    }
  }

  const subs = modelSubsystems(model)
  const subKeys = new Set(Object.keys(model.subsystems ?? {}))
  // The component's own declared names — the gate for namespacing the plain
  // string references a `join` clause carries (§5.5.6), and for the `update`
  // rules below. Computed BEFORE the variable loop because a rule's `when` /
  // `expression` is namespaced exactly like an equation side.
  const locals = new Set([...Object.keys(model.variables ?? {}), ...subKeys])
  const updateScope = { subsystemKeys: subKeys, locals }

  for (const [varName, variable] of Object.entries(model.variables ?? {})) {
    const namespaced = `${fullPrefix}.${varName}`
    let role: FlattenedVariableRole
    if (variable.type === 'parameter') {
      role = 'parameter'
    } else if (variable.type !== 'unknown') {
      // Fail closed on a retired 0.x type rather than silently filing it with
      // the unknowns: `state` / `observed` / `brownian` / `discrete` are gone.
      throw new FlattenError(
        `variable '${namespaced}' declares type '${String(variable.type)}', which esm 1.0.0 ` +
          `removed; the declared types are 'unknown' and 'parameter' (esm-spec §6.3)`,
      )
    } else if (observed.has(varName)) {
      role = 'observed'
    } else {
      role = 'state'
    }
    const flat = flattenedVariableOf(namespaced, role, variable, fullPrefix, updateScope)
    if (role !== 'parameter') component.declaredUnknowns.push(namespaced)
    if (role === 'parameter') component.parameters[namespaced] = flat
    else if (role === 'observed') {
      if (!inlined.has(varName)) component.stateVars[namespaced] = flat
      component.observed[namespaced] = flat
    } else component.stateVars[namespaced] = flat
  }

  // An observed unknown's defining relation is an ORDINARY equation with a
  // bare-variable LHS, so it travels through `equations` like any other.
  checkLocalHeadReferences(model, fullPrefix, subKeys)
  namespaceEquations(model.equations ?? [], component, fullPrefix, coordinates, subKeys, locals)
  component.loaderFields.push(...dataSourceFields(model.variables ?? {}, fullPrefix, dataSources))

  for (const [subName, subModel] of Object.entries(subs)) {
    mergeComponent(
      component,
      collectModel(subModel, `${fullPrefix}.${subName}`, dataSources, coordinates, dotted),
    )
  }
  return component
}

/** Collect a ReactionSystem (lowered to ODEs) into a {@link ComponentSystem}. */
function collectReactionSystem(
  rs: ReactionSystem,
  fullPrefix: string,
  dataSources: Record<string, DataSource>,
  coordinates: ReadonlySet<string>,
): ComponentSystem {
  const component = newComponent(fullPrefix)

  for (const [name, species] of Object.entries(rs.species ?? {})) {
    const namespaced = `${fullPrefix}.${name}`
    const flat: FlattenedVariable = {
      name: namespaced,
      type: species.constant === true ? 'parameter' : 'species',
      sourceSystem: fullPrefix,
    }
    if (species.units !== undefined) flat.units = species.units
    if (species.default !== undefined) flat.default = species.default
    if (species.description !== undefined) flat.description = species.description
    // A reservoir species is held fixed and emits no ODE, so it lowers to a
    // PARAMETER whose value is its declared default. It still resolves as a
    // concentration factor wherever a rate law references it.
    if (species.constant === true) component.parameters[namespaced] = flat
    else {
      component.stateVars[namespaced] = flat
      component.declaredUnknowns.push(namespaced)
    }
  }

  const paramVariables: Record<string, ModelVariable> = {}
  for (const [name, param] of Object.entries(rs.parameters ?? {})) {
    const namespaced = `${fullPrefix}.${name}`
    // Route through the same helper the model path uses, rather than
    // re-listing the fields here. Listing them twice is what let this lowering
    // silently drop `update` / `distribution` / `shape`: `update` is the ONLY
    // channel binding a parameter to a data source (esm-spec §5.4), so losing
    // it turns a data-driven parameter into a constant rather than merely
    // dropping an annotation. The cast is a codegen artifact — the schema's
    // `Parameter` and the hand-written `ModelVariable` describe the same shape,
    // but json2ts widens nested objects with index signatures.
    const asVariable = { ...param, type: 'parameter' } as unknown as ModelVariable
    paramVariables[name] = asVariable
    component.parameters[namespaced] = flattenedVariableOf(
      namespaced,
      'parameter',
      asVariable,
      fullPrefix,
    )
  }

  // Data-fed parameters (esm-spec §8.5), after the models' in the flattened order.
  component.loaderFields.push(...dataSourceFields(paramVariables, fullPrefix, dataSources))

  const locals = new Set([...Object.keys(rs.species ?? {}), ...Object.keys(rs.parameters ?? {})])

  if ((rs.reactions ?? []).length > 0) {
    namespaceEquations(
      lowerReactionsToEquations(rs, (name) => qualifiedReference(name, fullPrefix, rs)),
      component,
      fullPrefix,
      coordinates,
      undefined,
      locals,
    )
  }
  namespaceEquations(
    rs.constraint_equations ?? [],
    component,
    fullPrefix,
    coordinates,
    undefined,
    locals,
  )

  for (const [subName, subRs] of Object.entries(reactionSubsystems(rs))) {
    mergeComponent(
      component,
      collectReactionSystem(subRs, `${fullPrefix}.${subName}`, dataSources, coordinates),
    )
  }
  return component
}

// ---------------------------------------------------------------------------
// Coupling resolution
// ---------------------------------------------------------------------------

/**
 * Normalize an `operator_compose` `translate` map, INVERTED for matching.
 *
 * The authored direction is normative and is NOT symmetric (esm-spec §10.2,
 * esm-libraries-spec §4.7.1 step 2): for `"systems": [A, B]` every KEY names a
 * variable of `A` (`systems[0]`) and every VALUE names a variable of `B`
 * (`systems[1]`).
 *
 * The matching loop in {@link applyOperatorCompose} walks *B's* equations, so it
 * needs the map the other way round. This returns the INVERSE,
 * `{ b_name: [a_name, factor] }`. Indexing the authored (A-keyed) map by B's
 * dependent variable is the bug this function exists to prevent: a correctly
 * spelled `translate` map then matches nothing at all, and the whole coupling
 * entry becomes a silent no-op.
 *
 * Both endpoints are put into namespaced form first (a bare endpoint can never
 * match a namespaced dependent variable); see {@link qualifiedTranslatePairs}.
 * A `B._var` value is harmless: placeholder expansion runs FIRST
 * (esm-libraries-spec §4.7.1) and has already turned that equation into a
 * DIRECT match, which takes precedence over this map.
 */
function buildTranslateMap(entry: CouplingEntry): Record<string, [string, number]> {
  const out: Record<string, [string, number]> = {}
  for (const { key, value, factor } of qualifiedTranslatePairs(entry)) {
    if (value !== undefined) out[value] = [key, factor]
  }
  return out
}

/**
 * The states of `a` that `_var` stands for: its ODE states (esm-spec §6.3.1,
 * §6.4), and the species that nothing determines, in document order. An equation
 * of another component may be the one that differentiates a state, or that
 * determines a species: as its left-hand side, or as an algebraic constraint that
 * reads it.
 */
function placeholderTargets(
  components: Record<string, ComponentSystem>,
  a: ComponentSystem,
): string[] {
  const differentiated = new Set<string | undefined>()
  const determined = new Set<string>()
  for (const { equations } of Object.values(components)) {
    for (const eq of equations) {
      const name = lhsDependentVar(eq.lhs)
      if (derivativeNode(eq.lhs) !== undefined) differentiated.add(name)
      else if (name !== undefined) determined.add(name)
      else if (!isInitializationEquation(eq)) {
        for (const read of namesRead(eq.lhs, eq.rhs)) determined.add(read)
      }
    }
  }
  return Object.entries(a.stateVars)
    .filter(
      ([name, v]) => differentiated.has(name) || (v.type === 'species' && !determined.has(name)),
    )
    .map(([name]) => name)
}

/** The components `[A, B]` an `operator_compose` entry names. */
function composedPair(
  components: Record<string, ComponentSystem>,
  entry: CouplingEntry,
): [ComponentSystem, ComponentSystem] | undefined {
  const [a, b] = ((entry as { systems?: string[] }).systems ?? []).map((name) => components[name])
  return a === undefined || b === undefined ? undefined : [a, b]
}

/**
 * The unknowns of the operator model `b` that depend on `_var` (esm-spec §6.4),
 * in document order. An initialization equation defines no unknown.
 */
function placeholderUnknowns(b: ComponentSystem, others: readonly string[] = []): string[] {
  const equations = b.equations
    .filter((eq) => !isInitializationEquation(eq))
    .map(({ lhs, rhs }) => ({ defines: lhsDependentVar(lhs), names: namesRead(lhs, rhs) }))
  const seeds = [PLACEHOLDER_VAR, ...others]
  if (!equations.some(({ names }) => seeds.some((name) => names.has(name)))) return []
  const unknowns = b.declaredUnknowns.filter(
    (n) => Object.hasOwn(b.stateVars, n) || Object.hasOwn(b.observed, n),
  )
  return placeholderDependents(unknowns, equations, others)
}

/** A scalar state, and the index sets its operator model declares for `_var`. */
interface ScalarState {
  operator: string
  state: string
  axes: string[]
}

/**
 * The operator models of a document's `operator_compose` entries, and what
 * esm-spec §6.4 says of them before any instance is made.
 */
class OperatorModels {
  /** The systems each operator model is composed onto. */
  readonly targets = new Map<string, Set<string>>()
  /** The unknowns that depend on `_var`, by operator model. */
  dependent = new Map<string, readonly string[]>()
  /** Those that have one instance per state. */
  repeated = new Set<string>()
  /** The states whose grid is known only after the pointwise lift. */
  readonly scalarStates: ScalarState[] = []
  private readonly indexSets: Record<string, unknown>
  /** The declared shape of `_var`, by the path of a model or subsystem. */
  private readonly declared = new Map<string, string[]>()
  private readonly used = new Map<string, Set<string>>()
  /** Without a declaration, the most axes the equations give `_var`. */
  private readonly rank = new Map<string, number>()
  /** The declared shape and the definition of each dependent unknown, as authored. */
  private readonly shapes = new Map<string, string[] | undefined>()
  private readonly definitions = new Map<string, Expression>()

  constructor(
    readonly file: EsmFile,
    readonly components: Record<string, ComponentSystem>,
    entries: readonly CouplingEntry[],
  ) {
    this.indexSets = (file.index_sets ?? {}) as Record<string, unknown>
    for (const entry of entries) {
      const [a, b] = composedPair(components, entry) ?? []
      if (a === undefined || b === undefined) continue
      const targets = this.targets.get(b.name) ?? new Set()
      this.targets.set(b.name, targets.add(a.name))
    }
    for (const name of this.targets.keys()) {
      const b = components[name]!
      const declared = declaredAxes(file.models?.[name] as Model | undefined, name)
      for (const [path, shape] of declared) this.declared.set(path, shape)
      this.rank.set(name, declared.size > 0 ? 0 : placeholderRank(b.equations))
      const used = loopAxes(b.equations, this.indexSets)
      const shapes = [b.stateVars, b.parameters, b.observed].flatMap((table) =>
        Object.values(table).map((v) => v.shape ?? []),
      )
      for (const axis of [...declared.values(), ...shapes].flat()) used.add(axis)
      this.used.set(name, used)
    }
    this.findDependent()
  }

  /** The other operator models composed onto a system `name` is composed onto. */
  peers(name: string): string[] {
    const mine = this.targets.get(name) ?? new Set()
    return [...this.targets]
      .filter(([other, targets]) => other !== name && [...targets].some((a) => mine.has(a)))
      .map(([other]) => other)
  }

  /**
   * Find the unknowns that depend on `_var`. One of an operator model does too
   * when it reads one of another model composed onto the same system.
   */
  findDependent(): void {
    let found = new Map<string, readonly string[]>()
    for (let size = -1; ;) {
      const now = new Map(
        [...this.targets.keys()].map((name) => {
          const others = this.peers(name).flatMap((other) => found.get(other) ?? [])
          return [name, placeholderUnknowns(this.components[name]!, others)] as const
        }),
      )
      const total = [...now.values()].flat().length
      found = now
      if (total === size) break
      size = total
    }
    this.dependent = new Map([...found].filter(([, names]) => names.length > 0))
    this.repeated = new Set()
    for (const [operator, names] of this.dependent) {
      const b = this.components[operator]!
      for (const name of names) {
        if (Object.hasOwn(b.observed, name)) this.repeated.add(name)
        this.shapes.set(name, (b.observed[name] ?? b.stateVars[name])?.shape)
      }
      for (const { lhs, rhs } of b.equations) {
        if (typeof lhs === 'string' && names.includes(lhs)) this.definitions.set(lhs, rhs)
      }
    }
  }

  /**
   * Whether `entry` feeds a parameter of an operator model from an intermediate
   * of another one composed onto the same system.
   */
  joins(entry: CouplingEntry): boolean {
    const {
      from,
      to = '',
      transform,
    } = entry as { from?: string; to?: string; transform?: unknown }
    const target = to.split('.', 1)[0]!
    if (!this.targets.has(target)) return false
    if (!Object.hasOwn(this.components[target]!.parameters, to)) return false
    const names = namesRead(
      from,
      isNamedTransform(entry, transform) ? undefined : (transform as Expression | undefined),
    )
    return this.peers(target).some((o) => this.dependent.get(o)?.some((name) => names.has(name)))
  }

  /**
   * The axes of a state of `shape` that `operator` does not use: none when it is
   * written for more axes than it names.
   */
  private added(operator: string, shape: readonly string[]): string[] {
    const added = shape.filter((axis) => !this.used.get(operator)!.has(axis))
    return this.rank.get(operator)! <= shape.length - added.length ? added : []
  }

  private declaredIn(operator: string): string[][] {
    return [...this.declared]
      .filter(([path]) => path === operator || path.startsWith(`${operator}.`))
      .map(([, shape]) => shape)
  }

  /** The declared shape of `_var` in the model or subsystem at `path`. */
  declaredAt(path: string): string[] | undefined {
    for (let at = path; at !== ''; at = at.slice(0, Math.max(0, at.lastIndexOf('.')))) {
      const shape = this.declared.get(at)
      if (shape !== undefined) return shape
    }
    return undefined
  }

  /**
   * How the equations of `b` are read for `state`, a state of `a`; `undefined`
   * when they are read as authored. Refuses a state that lacks a declared axis.
   */
  frame(a: ComponentSystem, b: ComponentSystem, state: string): StateFrame | undefined {
    const shape = a.stateVars[state]!.shape ?? []
    const declared = this.declaredIn(b.name)
    if (shape.length === 0) {
      const axes = [...new Set(declared.flat())]
      if (axes.length > 0) this.scalarStates.push({ operator: b.name, state, axes })
      return undefined
    }
    const missing = declared.flat().find((axis) => !shape.includes(axis))
    if (missing !== undefined) {
      throw new PlaceholderAxisMissingError(b.name, state, shape, missing)
    }
    const added = this.added(b.name, shape)
    if (
      added.length === 0 &&
      declared.every((p) => p.length === shape.length && p.every((axis, i) => axis === shape[i]))
    ) {
      return undefined
    }

    const gained = new Map<string, string[]>()
    const stored = new Map<string, string[]>([[PLACEHOLDER_VAR, shape]])
    const definitions = new Map<string, Expression>()
    for (const operator of [b.name, ...this.peers(b.name)]) {
      for (const name of this.dependent.get(operator) ?? []) {
        const axes = this.added(operator, shape)
        gained.set(name, axes)
        const own = this.shapes.get(name)
        if (own !== undefined) stored.set(name, [...own, ...axes])
        else if (this.definitions.has(name)) definitions.set(name, this.definitions.get(name)!)
      }
    }
    const shapes = new Map<string, string[]>()
    for (const comp of Object.values(this.components)) {
      for (const table of [comp.stateVars, comp.parameters, comp.observed]) {
        for (const [name, v] of Object.entries(table)) {
          if (gained.has(name) || (v.shape == null && table === comp.observed)) continue
          shapes.set(name, v.shape ?? [])
        }
      }
      for (const { lhs, rhs } of comp.equations) {
        if (typeof lhs !== 'string' || gained.has(lhs)) continue
        if (Object.hasOwn(comp.observed, lhs) && comp.observed[lhs]!.shape == null) {
          definitions.set(lhs, rhs)
        }
      }
    }
    const spans =
      definitions.size > 0
        ? inferredShapes(new Map([...shapes, ...stored]), definitions, this.indexSets)
        : new Map<string, string[]>()
    for (const name of definitions.keys()) {
      if (!gained.has(name)) shapes.set(name, spans.get(name) ?? [])
    }
    for (const [name, axes] of gained) {
      if (stored.has(name)) continue
      const own = (spans.get(name) ?? []).filter((axis) => !axes.includes(axis))
      stored.set(name, [...own, ...axes])
    }
    return new StateFrame(added, stored, shapes, this.indexSets)
  }
}

/**
 * Count the parameter `name` of `comp`, which an Expression transform turned
 * into an observed, among the declared unknowns, at its place in the document.
 */
function declareObserved(file: EsmFile, comp: ComponentSystem, name: string): void {
  if (!Object.hasOwn(comp.observed, name)) return
  const order: string[] = []
  const collect = (model: Model, path: string): void => {
    order.push(...Object.keys(model.variables ?? {}).map((key) => `${path}.${key}`))
    for (const [key, sub] of Object.entries(model.subsystems ?? {})) {
      collect(sub as Model, `${path}.${key}`)
    }
  }
  collect(file.models![comp.name] as Model, comp.name)
  const inOrder = (names: Iterable<string>): string[] => {
    const held = new Set(names)
    return [...new Set([...order.filter((n) => held.has(n)), ...held])]
  }
  comp.declaredUnknowns = inOrder([...comp.declaredUnknowns, name])
  comp.observed = Object.fromEntries(
    inOrder(Object.keys(comp.observed)).map((n) => [n, comp.observed[n]!]),
  )
}

/**
 * Refuse a scalar state that is lifted onto a grid without an index set its
 * operator model declares for `_var` (esm-spec §6.4, "Axes of `_var`").
 */
function checkLiftedAxes(flat: FlattenedSystem, scalarStates: readonly ScalarState[]): void {
  for (const { operator, state: authored, axes } of scalarStates) {
    const state = renamed(flat.metadata.mergedVariableRenames, authored)
    const shape = flat.stateVariables[state]?.shape ?? []
    const missing = shape.length > 0 ? axes.find((axis) => !shape.includes(axis)) : undefined
    if (missing !== undefined)
      throw new PlaceholderAxisMissingError(operator, state, shape, missing)
  }
}

/** The intermediates of the operator models of a document, as authored. */
interface Intermediates {
  operators: OperatorModels
  /** The unknowns that depend on `_var`, by operator model. */
  dependent: ReadonlyMap<string, readonly string[]>
  /**
   * Whether a name stands in an instance scope: its path goes from an operator
   * model on to the name of a component, which is no subsystem of the model
   * (esm-spec §6.4, points 2 and 3).
   */
  inInstanceScope: (name: string) => boolean
}

function subsystemKeys(file: EsmFile, name: string): string[] {
  const component = (file.models?.[name] ?? file.reaction_systems?.[name]) as Model | undefined
  return Object.keys(component?.subsystems ?? {})
}

function intermediatesOf(operators: OperatorModels): Intermediates {
  const { file, components, dependent } = operators
  const inInstanceScope = (name: string): boolean => {
    const [operator, head, ...rest] = name.split('.') as [string, string?, ...string[]]
    return (
      head !== undefined &&
      rest.length > 0 &&
      dependent.has(operator) &&
      Object.hasOwn(components, head) &&
      !subsystemKeys(file, operator).includes(head)
    )
  }
  return { operators, dependent, inInstanceScope }
}

/**
 * The instance for the state `state` of the unknown `name` of `operator`: the
 * state's flattened name is a scope directly under the operator's.
 */
function instanceName(name: string, operator: string, state: string): string {
  return `${operator}.${state}${name.slice(operator.length)}`
}

/**
 * Refuse the instance scopes `operator.head.…` when `head` is a subsystem of the
 * operator model (esm-spec §6.4, point 3).
 */
function refuseTakenScopeName(
  file: EsmFile,
  operator: string,
  head: string,
  intermediate: string,
): void {
  if (!subsystemKeys(file, operator).includes(head)) return
  throw new PlaceholderScopeNameTakenError(
    `${ERROR_CODES.PLACEHOLDER_SCOPE_NAME_TAKEN}: '${operator}.${head}' is a subsystem, and also ` +
      `the start of the scope '${operator}.<state>' that holds the instances of ` +
      `'${intermediate}', which depends on \`_var\` (esm-spec §6.4). Rename the subsystem.`,
  )
}

/**
 * Refuse a `translate` endpoint that names an unknown that depends on `_var`:
 * instances are not matched, so it could have no effect (esm-spec §6.4, point 6).
 */
function refuseTranslatedUnknown(entry: CouplingEntry, { dependent }: Intermediates): void {
  const unknowns = new Set([...dependent.values()].flat())
  for (const { key, value } of qualifiedTranslatePairs(entry)) {
    for (const endpoint of [key, value]) {
      if (endpoint === undefined || !unknowns.has(endpoint)) continue
      throw new FlattenError(
        `${describeCoupling(entry)}: the translate endpoint '${endpoint}' names an unknown that ` +
          'depends on `_var`, which takes no part in the matching (esm-spec §6.4).',
        ERROR_CODES.UNRESOLVED_SCOPED_REF,
        { reference: endpoint },
      )
    }
  }
}

/**
 * Expand `_var` placeholders in B's equations against A's ODE states
 * (esm-spec §4.7.1): an equation like `D(_var, t) = -u·D(_var, wrt: x)` is cloned once
 * per ODE state of A, with `_var` substituted for the namespaced name.
 *
 * An observed unknown of B that depends on `_var` is expanded with it, into one
 * instance per state that stands where the authored one stood (esm-spec §6.4,
 * "Intermediate equations"). Returns the instances by authored name.
 */
function expandOperatorComposePlaceholders(
  operators: OperatorModels,
  entry: CouplingEntry,
  expanded: Set<string>,
): Record<string, string[]> {
  const [a, b] = composedPair(operators.components, entry) ?? []
  if (a === undefined || b === undefined) return {}
  const states = placeholderTargets(operators.components, a)
  if (states.length === 0) return {}
  expanded.add(b.name)
  return expandOntoStates(operators, a, b, states)
}

/**
 * {@link expandOperatorComposePlaceholders} onto `states` of A. With none, B's
 * equations on `_var` and its intermediates are removed.
 */
function expandOntoStates(
  operators: OperatorModels,
  a: ComponentSystem,
  b: ComponentSystem,
  states: readonly string[],
): Record<string, string[]> {
  // An earlier expansion may already have replaced the authored names.
  const dependent = (operators.dependent.get(b.name) ?? []).filter(
    (name) => Object.hasOwn(b.observed, name) || Object.hasOwn(b.stateVars, name),
  )
  const { file } = operators
  if (dependent.length > 0) {
    for (const x of states) refuseTakenScopeName(file, b.name, x.split('.', 1)[0]!, dependent[0]!)
  }
  const single = dependent.filter((name) => !Object.hasOwn(b.observed, name))
  if (single.length > 0 && states.length > 1) {
    throw new PlaceholderUnknownNotRepeatedError(
      `${ERROR_CODES.PLACEHOLDER_UNKNOWN_NOT_REPEATED}: operator_compose(${a.name} + ${b.name}): ` +
        `${single.join(', ')} depends on \`_var\` and is not an observed unknown, so it has no ` +
        `instance for each of the ${states.length} states of '${a.name}' (esm-spec §6.4).`,
    )
  }
  const made = new Map(
    dependent
      .filter((name) => !single.includes(name))
      .map((name) => [name, states.map((x) => instanceName(name, b.name, x))]),
  )
  // For each state, what stands for `_var` and for each repeated unknown, of B
  // and of the other operator models of its system.
  const read = operators
    .peers(b.name)
    .flatMap((other) =>
      (operators.dependent.get(other) ?? [])
        .filter((name) => operators.repeated.has(name))
        .map((name) => [name, other] as const),
    )
  const composes = b.equations.some(({ lhs, rhs }) => namesRead(lhs, rhs).has(PLACEHOLDER_VAR))
  const byShape = new Map<string, StateFrame | undefined>()
  const frames = states.map((x) => {
    if (!composes) return undefined
    const shape = a.stateVars[x]!.shape
    // Scalar states each register their own deferred axis check.
    if (!shape?.length) return operators.frame(a, b, x)
    const key = JSON.stringify(shape)
    if (!byShape.has(key)) byShape.set(key, operators.frame(a, b, x))
    return byShape.get(key)
  })
  const where = (k: number): string =>
    `operator_compose(${a.name} + ${b.name}), the state '${states[k]}' of shape [${a.stateVars[states[k]!]!.shape!.join(', ')}]`
  const bindings = states.map((x, k) => ({
    [PLACEHOLDER_VAR]: x,
    ...Object.fromEntries(read.map(([name, other]) => [name, instanceName(name, other, x)])),
    ...Object.fromEntries([...made].map(([name, names]) => [name, names[k]!])),
  }))

  b.equations = b.equations.flatMap((eq) => {
    const names = namesRead(eq.lhs, eq.rhs)
    const repeated =
      made.has(lhsDependentVar(eq.lhs) ?? '') ||
      names.has(PLACEHOLDER_VAR) ||
      read.some(([name]) => names.has(name))
    if (!repeated) return [eq]
    const placeholder = operators.declaredAt(eq.sourceSystem)
    // Each clone keeps B's contributions, and so B's component as their origin.
    return bindings.map((renames, k) => {
      const frame = frames[k]
      const read = (rhs: Expression): { lhs: Expression; rhs: Expression } =>
        frame?.lift({ lhs: eq.lhs, rhs }, placeholder, where(k)) ?? { lhs: eq.lhs, rhs }
      return mapContributions(
        eq,
        (e) => renameNames(read(e).rhs, renames),
        renameNames(read(eq.rhs).lhs, renames),
      )
    })
  })
  const withAddedAxes = (name: string, v: FlattenedVariable, k: number): FlattenedVariable => {
    const frame = frames[k]
    if (frame === undefined || frame.added.length === 0) return v
    const out = { ...v, shape: [...frame.stored.get(name)!] }
    if (v.default !== undefined) {
      out.default = frame.liftDefault(name, v.default, where(k)) as FlattenedVariable['default']
    }
    return out
  }
  if (frames[0] !== undefined) {
    for (const name of single) b.stateVars[name] = withAddedAxes(name, b.stateVars[name]!, 0)
  }
  if (made.size === 0) return {}
  const expanded = (table: FlattenedVariableMap): FlattenedVariableMap =>
    Object.fromEntries(
      Object.entries(table).flatMap(
        ([name, v]) =>
          made
            .get(name)
            ?.map((instance, k) => [
              instance,
              mapVariableBounds({ ...withAddedAxes(name, v, k), name: instance }, (e) =>
                renameNames(e, bindings[k]!),
              ),
            ]) ?? [[name, v]],
      ),
    )
  b.stateVars = expanded(b.stateVars)
  b.observed = expanded(b.observed)
  b.declaredUnknowns = b.declaredUnknowns.flatMap((name) => made.get(name) ?? [name])
  return Object.fromEntries(made)
}

/**
 * Rename instances, or the authored names that stand for one, everywhere in the
 * component tables.
 */
function renameInstances(
  components: Record<string, ComponentSystem>,
  renames: Record<string, string>,
): void {
  if (Object.keys(renames).length === 0) return
  retargetMergedNames(components, renames)
  const moved = (table: FlattenedVariableMap): FlattenedVariableMap =>
    Object.fromEntries(
      Object.entries(table).map(([name, v]) => {
        const next = renamed(renames, name)
        return [next, next === name ? v : { ...v, name: next }]
      }),
    )
  for (const comp of Object.values(components)) {
    comp.stateVars = moved(comp.stateVars)
    comp.observed = moved(comp.observed)
    comp.declaredUnknowns = [...new Set(comp.declaredUnknowns.map((n) => renamed(renames, n)))]
  }
}

/**
 * Rename the instance scope of each state that `merged` renames, so that it
 * always carries the state's surviving name (esm-spec §6.4, point 2). Returns
 * the instances' renames.
 *
 * Two states merged into one have one scope. Their instances of an unknown are
 * then the same definition, and the first stands for both.
 */
function renameInstanceScopes(
  operators: OperatorModels,
  instances: Record<string, string[]>,
  merged: Record<string, string>,
): Record<string, string> {
  const { file, components } = operators
  const moved: Record<string, string> = {}
  if (Object.keys(merged).length === 0) return moved
  // Another operator model may already read an instance that is not made yet.
  const pending: Record<string, string> = {}
  for (const name of operators.repeated) {
    if (Object.hasOwn(instances, name)) continue
    const operator = name.split('.', 1)[0]!
    for (const [state, survivor] of Object.entries(merged)) {
      pending[instanceName(name, operator, state)] = instanceName(name, operator, survivor)
    }
  }
  renameInstances(components, pending)
  for (const [name, names] of Object.entries(instances)) {
    const operator = name.split('.', 1)[0]!
    const tail = name.slice(operator.length)
    for (const instance of names) {
      const state = instance.slice(operator.length + 1, -tail.length)
      if (!Object.hasOwn(merged, state)) continue
      refuseTakenScopeName(file, operator, merged[state]!.split('.', 1)[0]!, name)
      moved[instance] = instanceName(name, operator, merged[state]!)
    }
    const kept = new Set(names.filter((n) => !Object.hasOwn(moved, n)))
    for (const instance of names) {
      if (!Object.hasOwn(moved, instance)) continue
      if (kept.has(moved[instance]!)) {
        const b = components[operator]!
        b.equations = b.equations.filter((eq) => lhsDependentVar(eq.lhs) !== instance)
      }
      kept.add(moved[instance]!)
    }
    instances[name] = [...new Set(names.map((n) => renamed(moved, n)))]
  }
  renameInstances(components, moved)
  return moved
}

/** The intermediates that have more than one instance. */
function severalInstances(instances: Record<string, string[]>): Array<[string, string[]]> {
  return Object.entries(instances).filter(([, names]) => names.length > 1)
}

/** Refuse `reader`, which gives the authored name of one of `several` in `names`. */
function refuseAmbiguous(
  names: ReadonlySet<string>,
  several: ReadonlyArray<[string, string[]]>,
  reader: string,
): void {
  const [name, instances] = several.find(([authored]) => names.has(authored)) ?? []
  if (name === undefined) return
  throw new PlaceholderInstanceAmbiguousError(
    `${ERROR_CODES.PLACEHOLDER_INSTANCE_AMBIGUOUS}: ${reader} reads '${name}', an intermediate of ` +
      'an operator model that has one instance per matched state (esm-spec §6.4). Name one of ' +
      `them: ${instances!.join(', ')}.`,
  )
}

/**
 * {@link refuseAmbiguous} for an event or an update rule of the component at
 * `owner`, whose names may still be local to it. One of the operator model
 * itself is refused as not repeated (esm-spec §6.4, point 7).
 */
function refuseNotRepeated(
  names: ReadonlySet<string>,
  several: ReadonlyArray<[string, string[]]>,
  owner: string,
  reader: string,
): void {
  const root = owner.split('.', 1)[0]
  for (const [name, instances] of several) {
    if (name.split('.', 1)[0] !== root) continue
    if (!names.has(name) && ![...names].some((read) => `${owner}.${read}` === name)) continue
    throw new PlaceholderUnknownNotRepeatedError(
      `${ERROR_CODES.PLACEHOLDER_UNKNOWN_NOT_REPEATED}: ${reader} of '${owner}' reads or sets ` +
        `'${name}', which has one instance per matched state, and the operator model's events ` +
        'and update handlers are not repeated (esm-spec §6.4). Name one instance: ' +
        `${instances.join(', ')}.`,
    )
  }
  refuseAmbiguous(names, several, reader)
}

/**
 * Refuse a name in an instance scope that is no instance, and the authored name
 * of an intermediate without one (esm-spec §6.4, point 5).
 */
function refuseUnknownInstance(
  names: ReadonlySet<string>,
  metadata: FlattenMetadata,
  { inInstanceScope }: Intermediates,
  reader: string,
): void {
  const known = new Set(Object.values(metadata.placeholderInstances).flat())
  const unknown = [...names].find(
    (name) =>
      !known.has(name) &&
      !Object.hasOwn(metadata.mergedVariableRenames, name) &&
      (metadata.placeholderInstances[name]?.length === 0 || inInstanceScope(name)),
  )
  if (unknown === undefined) return
  throw new FlattenError(
    `${reader} reads '${unknown}', but no instance of an operator model's intermediates has this ` +
      'name (esm-spec §6.4).',
    ERROR_CODES.UNRESOLVED_SCOPED_REF,
    { reference: unknown },
  )
}

/**
 * Refuse a reference that gives the authored name of an intermediate with
 * several instances, or a name in an instance scope that is no instance
 * (esm-spec §6.4, point 5), wherever it stands: an equation, a bound, a
 * parameter's `update` or a coupling entry. Events are checked where they are
 * namespaced ({@link namespaceEvents}).
 */
function checkInstanceReferences(
  components: Record<string, ComponentSystem>,
  entries: readonly CouplingEntry[],
  applied: ReadonlySet<CouplingEntry>,
  metadata: FlattenMetadata,
  intermediates: Intermediates,
): void {
  const several = severalInstances(metadata.placeholderInstances)
  if (Object.keys(metadata.placeholderInstances).length === 0) return
  const check = (names: ReadonlySet<string>, reader: string): void => {
    refuseAmbiguous(names, several, reader)
    refuseUnknownInstance(names, metadata, intermediates, reader)
  }
  for (const comp of Object.values(components)) {
    for (const { lhs, rhs, sourceSystem } of comp.equations) {
      const defined = lhsDependentVar(lhs)
      const which = defined === undefined ? 'a constraint' : `the equation for '${defined}'`
      check(namesRead(lhs, rhs), `${which} of '${sourceSystem}'`)
    }
    for (const table of [comp.stateVars, comp.observed, comp.parameters]) {
      for (const [name, v] of Object.entries(table)) {
        check(namesRead(v.lb, v.ub), `a bound of '${name}'`)
        for (const rule of updateRules(v.update)) {
          const names = new Set<string>()
          mapUpdateExpressions(rule as ParameterUpdateSpec, (expr, fileVariable) => {
            namesRead(expr).forEach((read) => read !== fileVariable && names.add(read))
            return expr
          })
          // A handler's names stay as authored, local to the component.
          const { handler } = rule as { handler?: { read_vars?: string[] } }
          const owner = v.sourceSystem ?? comp.name
          handler?.read_vars?.forEach((read) => names.add(read).add(`${owner}.${read}`))
          const reader = `the update of '${name}'`
          refuseNotRepeated(names, several, owner, reader)
          refuseUnknownInstance(names, metadata, intermediates, reader)
        }
      }
    }
  }
  entries.forEach((entry, index) => {
    if (applied.has(entry)) return // read per state
    const names = new Set<string>()
    const add = (...exprs: unknown[]): void => {
      namesRead(...(exprs as Expression[])).forEach((name) => names.add(name))
    }
    if (entry.type === 'variable_map') {
      const { from, to, transform } = entry as { from?: string; to?: string; transform?: unknown }
      add(from, to)
      if (!isNamedTransform(entry, transform)) add(transform)
    } else if (entry.type === 'couple') {
      const { equations = [] } = (entry.connector ?? {}) as {
        equations?: Array<{ from?: string; to?: string; expression?: Expression }>
      }
      for (const { from, to, expression } of equations) add(from, to, expression)
    }
    check(names, `coupling[${index}]`)
  })
}

/**
 * Merge B's equations into A by matching dependent variables (esm-spec §4.7.1):
 * for each B equation with LHS `D(x, t)`, find A's equation with the same LHS
 * (translation-aware) and SUM their RHS. Unmatched B equations survive unchanged
 * — and, since issue #195, are REPORTED: an entry that merges nothing at all, or
 * only some of what B authored, emits `operator_compose_no_merge` /
 * `operator_compose_partial_merge`, and throws outright when the entry declares
 * `require_match`. Preserving an unmatched equation quietly is what made
 * "merged everything" and "merged nothing" the same observable outcome.
 *
 * `intermediates` holds the names of operator models' intermediates and of their
 * instances, which take no part in the matching (esm-spec §6.4, point 6).
 */
/**
 * Fold a merge's fresh rename map into the running document-wide one.
 *
 * Renames CHAIN: if an earlier `operator_compose` merged `B.x` onto `A.x` and a
 * later one merges `A.x` onto `C.x`, a document that still names `B.x` must land
 * on `C.x` — so the accumulated map's VALUES are retargeted through the new map
 * before the new pairs are added.
 */
function composeRenames(acc: Record<string, string>, next: Record<string, string>): void {
  for (const gone of Object.keys(acc)) acc[gone] = next[acc[gone]] ?? acc[gone]
  Object.assign(acc, next)
}

/**
 * Rewrite a built `translate` map off names an earlier merge deleted.
 *
 * Both endpoints are rewritten: an earlier entry may have consumed either the
 * A-side or the B-side spelling this entry names (issue #230).
 */
function retargetTranslateMap(
  translate: Record<string, [string, number]>,
  renames: Record<string, string>,
): Record<string, [string, number]> {
  if (Object.keys(renames).length === 0) return translate
  const out: Record<string, [string, number]> = {}
  for (const [bName, [aName, factor]] of Object.entries(translate)) {
    out[renames[bName] ?? bName] = [renames[aName] ?? aName, factor]
  }
  return out
}

/**
 * Rewrite a not-yet-applied coupling entry's BY-NAME endpoints (issue #230).
 *
 * `operator_compose` runs before `couple` and `variable_map` (§4.7.5 step 3
 * ordering) and a renaming merge DELETES the spelling it consumed. The
 * document-wide retarget ({@link retargetMergedNames}) reaches equation ASTs
 * only — a connector's `from`/`to` and a `variable_map`'s `from`/`to` are plain
 * scoped-reference STRINGS carried on the entry, so an entry that has not run
 * yet can still name a state that has moved. Resolve those endpoints onto the
 * surviving spelling rather than let them dangle. The entry is COPIED, so the
 * source document keeps what its author wrote.
 */
function retargetPendingEntry(
  entry: CouplingEntry,
  renames: Record<string, string>,
): CouplingEntry {
  if (Object.keys(renames).length === 0) return entry
  const e = entry as unknown as Record<string, unknown>
  const ren = (name: unknown): unknown =>
    typeof name === 'string' ? (renames[name] ?? name) : name

  if (entry.type === 'couple') {
    const connector = e.connector as { equations?: unknown[] } | undefined
    if (connector?.equations === undefined || connector.equations.length === 0) return entry
    const equations = connector.equations.map((raw) => {
      const ceq = raw as Record<string, unknown>
      const out: Record<string, unknown> = { ...ceq, from: ren(ceq.from), to: ren(ceq.to) }
      if (ceq.expression !== undefined) {
        out.expression = renameNames(ceq.expression as Expression, renames)
      }
      return out
    })
    return { ...e, connector: { ...connector, equations } } as unknown as CouplingEntry
  }
  if (entry.type === 'variable_map') {
    const out: Record<string, unknown> = { ...e, from: ren(e.from), to: ren(e.to) }
    if (e.transform !== undefined && !isNamedTransform(entry, e.transform)) {
      out.transform = renameNames(e.transform as Expression, renames)
    }
    return carryTemplateOrigin(entry, out) as unknown as CouplingEntry
  }
  return entry
}

/**
 * The left-hand side of two merged equations for `target` (esm-libraries-spec
 * §4.7.1 step 4): the derivative one if there is one, A's when both or neither
 * are. When one of them is for a whole variable that declares a `shape`, so is
 * the merged one, `D(target)` or `target`: the other covers the same elements.
 */
function mergedLhs(
  aLhs: Expression,
  bLhs: Expression,
  target: string,
  shape: readonly string[] | undefined,
): Expression {
  const lhs = derivativeNode(aLhs) === undefined && derivativeNode(bLhs) !== undefined ? bLhs : aLhs
  const whole = writesWholeVariable(aLhs) || writesWholeVariable(bLhs)
  if (!whole || !shape?.length) return lhs
  const derivative = derivativeNode(lhs)
  return derivative === undefined ? target : { ...derivative, args: [target] }
}

/**
 * The one of A's equations at `positions`, all for the variable of `bSide`, that
 * B's equation is added to (esm-libraries-spec §4.7.1 step 3): the last that
 * writes the same elements in the same loops. Its position and the two left-hand
 * sides, each with its own loops.
 */
function sidesWritingTheSameCells(
  aEquations: readonly FlattenedEquation[],
  positions: readonly number[],
  bSide: Expression | undefined,
  shape: readonly string[] | undefined,
  indexSets: Readonly<Record<string, unknown>>,
): { i: number; aSide: Expression; bSide: Expression } | undefined {
  if (bSide === undefined) return undefined
  for (const i of [...positions].reverse()) {
    const aSide = withOwnLoops(aEquations[i].lhs, aEquations[i].rhs)
    if (aSide !== undefined && sameCells(aSide, bSide, shape, indexSets)) return { i, aSide, bSide }
  }
  return undefined
}

/** The `shape` the component that declares `name` gives it. */
function declaredShape(
  components: Record<string, ComponentSystem>,
  name: string,
): readonly string[] | undefined {
  for (const { stateVars, observed, parameters } of Object.values(components)) {
    const declared = stateVars[name] ?? observed[name] ?? parameters[name]
    if (declared !== undefined) return declared.shape
  }
  return undefined
}

function applyOperatorCompose(
  components: Record<string, ComponentSystem>,
  entry: CouplingEntry,
  renames: Record<string, string>,
  indexSets: Readonly<Record<string, unknown>>,
  intermediates: ReadonlySet<string>,
): Record<string, string> {
  const systems = (entry as unknown as { systems?: string[] }).systems
  if (systems === undefined || systems.length < 2) return {}
  const a = components[systems[0]]
  const b = components[systems[1]]
  if (a === undefined || b === undefined) return {}

  const translate = retargetTranslateMap(buildTranslateMap(entry), renames)

  // A variable written region by region has several equations.
  const aIndex: Record<string, number[]> = {}
  a.equations.forEach((eq, i) => {
    const dep = lhsDependentVar(eq.lhs)
    if (dep !== undefined && !intermediates.has(dep)) (aIndex[dep] ??= []).push(i)
  })

  // Whole or unresolved sides need the full sameCells search.
  const byRegion = new Map<string, Map<string, number[]>>()
  for (const [dep, positions] of Object.entries(aIndex)) {
    if (positions.length < 2) continue
    const buckets = new Map<string, number[]>()
    for (const i of positions) {
      const { lhs, rhs } = a.equations[i]
      const side = withOwnLoops(lhs, rhs)
      const region = side === undefined ? undefined : lhsWrite(side, indexSets)?.region
      if (region?.kind !== 'box') {
        buckets.clear()
        break
      }
      const key = JSON.stringify(region.box)
      const bucket = buckets.get(key) ?? []
      bucket.push(i)
      buckets.set(key, bucket)
    }
    if (buckets.size) byRegion.set(dep, buckets)
  }

  const survivingB: FlattenedEquation[] = []
  // `bDep -> targetDep` for every match that RENAMED the dependent variable.
  const mergedAway: Record<string, string> = {}
  // The subset of `mergedAway` the BARE-NAME fallback produced. Its surviving
  // spelling is settled by ownership below, not by which side was `systems[0]`.
  const bareMatches: Record<string, string> = {}
  // Positions in `a.equations` this entry merged INTO, for the reattribution
  // below. Collected rather than acted on in place because `aIndex` indexes
  // `a.equations` POSITIONALLY and stays live until the last B equation has been
  // matched — relocating an equation mid-loop would invalidate it.
  const mergedPositions = new Set<number>()
  // §4.7.1 step 5's merge tally. `authored` counts the B equations that COULD
  // match (one with no extractable dependent variable is not a contribution and
  // is exempt by construction); `unmatched` records the ones that did not, in
  // document order, because naming them is what turns the diagnostic into a fix.
  let authored = 0
  const unmatched: string[] = []
  for (const bEq of b.equations) {
    const bDep = lhsDependentVar(bEq.lhs)
    if (bDep === undefined || intermediates.has(bDep)) {
      survivingB.push(bEq)
      continue
    }
    authored += 1

    // Resolve A's target for this dependent variable. §4.7.1 step 3 lists the
    // match kinds in PRECEDENCE order: DIRECT first, then TRANSLATION, then the
    // bare-name fallback. Direct-first is load-bearing, not cosmetic:
    // placeholder expansion has already rewritten `_var` to A's own variable
    // name, so an expanded equation IS a direct match. Consulting `translate`
    // first lets a map keyed by A's names hit spuriously on that rewritten name
    // and redirect the match to a target that does not exist — turning a working
    // composition into a spurious ConflictingDerivativeError. That is exactly
    // the `translate: { "A.x": "B._var" }` redundancy invariant of §10.2: naming
    // `_var` explicitly asks for something automatic, and MUST stay harmless.
    let targetDep = bDep
    let factor = 1
    let isBareMatch = false
    if (Object.prototype.hasOwnProperty.call(aIndex, bDep)) {
      // Direct match — `targetDep` is already right.
    } else if (Object.prototype.hasOwnProperty.call(translate, bDep)) {
      const mapped = translate[bDep]
      targetDep = mapped[0]
      factor = mapped[1]
    } else {
      // Map a bare name from B back to A's equivalent.
      const short = bDep.includes('.') ? bDep.slice(bDep.indexOf('.') + 1) : bDep
      for (const ad of Object.keys(aIndex)) {
        if (ad.endsWith(`.${short}`)) {
          targetDep = ad
          isBareMatch = true
          break
        }
      }
    }

    if (Object.prototype.hasOwnProperty.call(aIndex, targetDep)) {
      // Step 3: the equation of A that writes the same elements in the same loops.
      const shape = declaredShape(components, targetDep)
      const bLhs = withOwnLoops(substitute(bEq.lhs, { [bDep]: targetDep }) as Expression, bEq.rhs)
      let positions = aIndex[targetDep]
      const buckets = byRegion.get(targetDep)
      if (buckets && bLhs !== undefined) {
        const region = lhsWrite(bLhs, indexSets)?.region
        if (region?.kind === 'box') positions = buckets.get(JSON.stringify(region.box)) ?? []
      }
      const sides = sidesWritingTheSameCells(a.equations, positions, bLhs, shape, indexSets)
      if (sides === undefined) {
        throw new ConflictingDerivativeError(
          `operator_compose(${a.name} + ${b.name}): the equations of ${a.name} and ${b.name} for ` +
            `'${targetDep}' are over different index ranges, so their right-hand sides cannot be ` +
            'added cell by cell (esm-libraries-spec §4.7.1). Write both over the same ranges, in ' +
            'the same axis order.',
        )
      }
      const { i, aSide, bSide } = sides
      const aEq = a.equations[i]
      // §4.7.1 step 4: on a TRANSLATION match, B's dependent variable is
      // rewritten to A's target throughout `rhs_B` before summing — a
      // `translate` pair names two spellings of the SAME quantity (§10.2), and
      // B's own defining equation was just consumed by this merge, so leaving
      // B's spelling behind would strand it as an unknown nothing defines. Only
      // the dependent variable is rewritten; B's parameters and observeds keep
      // their names. On a direct match the two names are equal and on a
      // placeholder match the expansion already substituted, so in both cases
      // this is the identity.
      //
      // B's contributions are APPENDED to A's, in order, origins unchanged
      // (§4.7.5 provenance table). A `translate` factor scales B's one
      // contribution; when B already carries several, they collapse into ONE
      // `factor * (b1 + b2 + ...)` whose origins are the union: indivisible,
      // because distributing the factor would change the arithmetic.
      let bContribs = contributionsOf(bEq).map((c) =>
        withExpr(c, substitute(c.expr, { [bDep]: targetDep }) as Expression),
      )
      if (factor !== 1) bContribs = [scaleContributions(factor, bContribs)]
      a.equations[i] = equationFrom(
        aEq,
        [...contributionsOf(aEq), ...bContribs],
        mergedLhs(aSide, bSide, targetDep, shape),
      )
      mergedPositions.add(i)
      if (targetDep !== bDep) {
        mergedAway[bDep] = targetDep
        if (isBareMatch) bareMatches[bDep] = targetDep
      }
    } else {
      unmatched.push(bDep)
      survivingB.push(bEq)
    }
  }
  b.equations = survivingB

  reportOperatorComposeMerge(entry, systems[0], systems[1], authored, unmatched)

  // §4.7.1 step 3, the bare-name fallback's OWNERSHIP rule. A bare-name match
  // asserts that A's `x` and B's `x` are one state under two spellings; the
  // surviving spelling is the OWNER's, not `systems[0]`'s, so that flipping the
  // entry's argument order cannot change which state name — and therefore which
  // INITIAL CONDITION — comes out the far side.
  const inverted: Record<string, string> = {}
  for (const [bDep, targetDep] of Object.entries(bareMatches)) {
    if (bareNameOwner(components, systems[0], systems[1], bDep, targetDep) === bDep) {
      inverted[targetDep] = bDep
      delete mergedAway[bDep]
    }
  }
  if (Object.keys(inverted).length > 0) {
    // Retarget BEFORE the reattribution: the reattribution reads each merged
    // equation's dependent variable to decide whose bag it belongs in, and after
    // this rewrite that variable is the owner's spelling. Running it first would
    // file the merged tendency under the name that just went away.
    retargetMergedNames(components, inverted)
    for (const gone of Object.keys(inverted)) {
      const owner = components[gone.split('.')[0]]
      if (owner !== undefined) {
        delete owner.stateVars[gone]
        delete owner.observed[gone]
      }
    }
  }

  // `a === b` is a self-compose (`"systems": ["X", "X"]`), which nothing rejects
  // and which has just rebound the one shared array out from under
  // `mergedPositions`. The reattribution would be the identity there anyway — A
  // and the variable owner are the same component — so skip it rather than index
  // an array the positions no longer describe.
  if (a !== b) reattributeMergedEquations(components, systems[0], mergedPositions)

  // §4.7.1 step 4, last bullet: THE MERGED-AWAY NAME DOES NOT SURVIVE. A
  // renaming match — a translation match, or the bare-name fallback, which is a
  // name-based translation — CONSUMES B's defining equation, so B's declaration
  // of that name is left with nothing to constrain it. An unknown with no
  // defining equation classifies as ALGEBRAIC (§6.3.1), so keeping it hands the
  // solver a state with no constraint: structurally singular, and rejected far
  // downstream of the coupling that caused it. §10.2 says the pair names ONE
  // quantity, so only A's spelling survives: every remaining reference to the
  // dead name is retargeted at A's FIRST, then the stranded declaration is
  // dropped.
  //
  // The retarget is DOCUMENT-WIDE, not B-local: a third system is free to
  // reference `B.x` by its scoped name, and pruning the declaration while
  // leaving that reference dangling would trade one broken system for another.
  if (Object.keys(mergedAway).length > 0) {
    retargetMergedNames(components, mergedAway)
    for (const gone of Object.keys(mergedAway)) {
      delete b.stateVars[gone]
      delete b.observed[gone]
    }
  }

  // Everything this entry deleted, in one map, for the caller's running
  // document-wide rename (issue #230). `inverted` rides along because it is the
  // same operation pointed the other way — the loser of an ownership decision is
  // merged away exactly like the loser of a translation match.
  return { ...mergedAway, ...inverted }
}

/**
 * Is `dep` a STATE variable of the (partly flattened) component tables?
 *
 * A state is the thing that carries an initial condition, which is the whole of
 * what a bare-name match decides between. An observed carries none.
 */
function isStateVar(components: Record<string, ComponentSystem>, dep: string): boolean {
  const comp = components[dep.split('.')[0]]
  return (
    comp !== undefined && Object.hasOwn(comp.stateVars, dep) && !Object.hasOwn(comp.observed, dep)
  )
}

/**
 * Which spelling owns the quantity a bare-name match unified?
 * (esm-libraries-spec §4.7.1 step 3.)
 *
 * A DIRECT match needs no decision (the two names are equal) and a `translate`
 * match is the author naming the surviving spelling explicitly. The BARE-NAME
 * fallback is the one that has to choose, and choosing `systems[0]` — what this
 * binding did before — makes an `operator_compose` entry mean different things
 * in its two argument orders: flipping `systems` silently swapped which state
 * name, and which INITIAL CONDITION, came out the far side.
 *
 * Ownership follows the variable's own namespace, the direction step 4's
 * merged-equation reattribution already reaches in. The merge deletes one of the
 * two names, so the question is which of them the flattened system keeps:
 *
 * - **Both are STATES** — each carries its own initial condition, and nothing in
 *   the document says which one the merged tendency should integrate from.
 *   Refused, because deciding it here is exactly the silent choice issue #195 is
 *   about. The author says what they mean with `translate`, which names the
 *   surviving spelling outright, or with `require_match`.
 * - **Exactly one is a state** — the other carries no initial condition, so
 *   there is nothing to lose by renaming onto the state. That one is the owner,
 *   in either argument order.
 * - **Neither is** — no initial condition is at stake either way; the incumbent
 *   (`systems[0]`'s spelling) stands, as before.
 */
function bareNameOwner(
  components: Record<string, ComponentSystem>,
  aName: string,
  bName: string,
  bDep: string,
  targetDep: string,
): string {
  const bState = isStateVar(components, bDep)
  const aState = isStateVar(components, targetDep)
  if (bState && aState) {
    throw new OperatorComposeAmbiguousBareNameError(
      `${ERROR_CODES.OPERATOR_COMPOSE_AMBIGUOUS_BARE_NAME}: operator_compose(${aName} + ` +
        `${bName}) matched '${bDep}' to '${targetDep}' on their shared local name alone, ` +
        `but BOTH are state variables and the merge keeps only one. Each carries its own ` +
        `initial condition, so the choice decides which the flattened system integrates ` +
        `from, and the document does not express it. Name the surviving spelling with a ` +
        `\`translate\` entry ({'${targetDep}': '${bDep}'}), or rename one of them.`,
    )
  }
  return bState ? bDep : targetDep
}

/**
 * Report an `operator_compose` entry that merged nothing, or only some of what
 * the operator side authored (esm-libraries-spec §4.7.1 step 5).
 *
 * Preserving an unmatched equation is correct — an operator system may
 * legitimately contribute states of its own — but preserving it SILENTLY leaves
 * "merged everything" and "merged nothing" indistinguishable, and both wrong
 * outcomes reachable from a document that is spec-valid and loads clean.
 *
 * `require_match` is TRI-STATE, and the three states are three different things
 * an author can mean:
 *
 * | `require_match` | zero merged                       | some but not all      |
 * |:----------------|:----------------------------------|:----------------------|
 * | absent          | `operator_compose_no_merge` ERROR | partial-merge warning |
 * | `true`          | `operator_compose_require_match_unmatched` ERROR (both) ||
 * | `false`         | permitted, silently               | permitted, silently   |
 *
 * ZERO merged is an error by default because such an entry is indistinguishable
 * from an entry that is not there. PARTIAL stays a warning because an operator
 * may legitimately contribute states of its own alongside the ones it does
 * merge, and the format cannot tell the two apart.
 *
 * `require_match: false` is the explicit opt-out — the author declaring a
 * standalone-contributing operator. It is a DECLARATION, not a default: an
 * absent flag means "I have not said", which is why it is the case that errors.
 */
function reportOperatorComposeMerge(
  entry: CouplingEntry,
  aName: string,
  bName: string,
  authored: number,
  unmatched: string[],
): void {
  if (authored === 0 || unmatched.length === 0) return
  const requireMatch = (entry as unknown as { require_match?: boolean }).require_match
  // The author has declared a standalone-contributing operator. Nothing to
  // report: an unmatched equation is what they said to expect.
  if (requireMatch === false) return
  const merged = authored - unmatched.length
  const where = `operator_compose(${aName} + ${bName})`
  const names = unmatched.join(', ')
  if (requireMatch === true) {
    throw new OperatorComposeRequireMatchError(
      `${ERROR_CODES.OPERATOR_COMPOSE_REQUIRE_MATCH_UNMATCHED}: ${where} declares ` +
        `\`require_match\` and merged ${merged} of ${authored} equations '${bName}' ` +
        `authored; no equation of '${aName}' matches: ${names}`,
    )
  }
  if (merged === 0) {
    throw new OperatorComposeNoMergeError(
      `${ERROR_CODES.OPERATOR_COMPOSE_NO_MERGE}: ${where} merged NONE of the ${authored} ` +
        `equations '${bName}' authored; no equation of '${aName}' matches: ${names}. The ` +
        `entry is indistinguishable from one that is not there — '${bName}' would ` +
        `integrate decoupled from its own defaults and '${aName}' would receive no ` +
        `contribution. If '${bName}' really does contribute only states of its own, ` +
        `declare it with \`require_match: false\` on this entry.`,
    )
  }
  console.warn(
    `${ERROR_CODES.OPERATOR_COMPOSE_PARTIAL_MERGE}: ${where} merged ${merged} of ` +
      `${authored} equations '${bName}' authored; unmatched dependent variable(s): ` +
      `${names}. The unmatched equations are preserved unchanged (esm-libraries-spec ` +
      `§4.7.1 step 5), so they integrate DECOUPLED from '${aName}'. Set ` +
      `\`require_match: true\` if they were meant to be contributions, or ` +
      `\`require_match: false\` if they were not.`,
  )
}

/**
 * Move each freshly merged equation into its dependent variable's component.
 *
 * A composed tendency is no longer any single author's contribution, so
 * esm-libraries-spec §4.7.1 step 4 attributes it to the system that OWNS its
 * dependent variable rather than to the `systems[0]` that happened to carry the
 * surviving equation. Where A already IS that system — the ordinary
 * `["Chemistry", "Advection"]` spelling, and every fixture in the shared tree
 * before this one — the move is the identity and nothing changes.
 *
 * Where it is NOT the identity is a document that CHAINS compose entries over
 * one state with the OPERATOR as A:
 *
 * ```json
 * {"type": "operator_compose", "systems": ["Sink", "Chem"]}
 * {"type": "operator_compose", "systems": ["Src",  "Chem"]}
 * {"type": "operator_compose", "systems": ["Chem", "Adv"], "lifting": "pointwise"}
 * ```
 *
 * with `Sink` and `Src` authoring `D(Chem.X, t) = …` directly. §4.7.1 permits it
 * and `reseact.esm` is built on it (deposition, then emission, then the
 * transport lift). Entry 1 consumes Chem's own equation and leaves the sum in
 * `components.Sink.equations`; entry 2 then walks `components.Src` and
 * `components.Chem` and cannot see it. Both the composed tendency and Src's
 * un-merged contribution reach {@link assembleSystem}, which raises
 * `ConflictingDerivativeError` for `Chem.O3` — loud rather than corrupt, but the
 * document is spec-valid and must flatten. Relocating the merge to
 * `components.Chem` is what puts it back where the next entry looks for it, in
 * either role.
 *
 * The component bag is this binding's analogue of the reference
 * implementation's per-equation owner (Julia `coupling_apply.jl`, the
 * `new_owners[j] = _component_root(dep)` line): membership in
 * `components[X].equations` is the only record of who authored an equation, and
 * after namespacing an operator's equation for a chemistry species is textually
 * indistinguishable from the chemistry component's own.
 *
 * POSITION. §4.7.5 step 4 makes document order normative, and a relocated
 * equation is APPENDED to the owner's list rather than inserted at the slot of
 * the B equation it consumed. Appending is what reproduces the reference order:
 * each merge trails the ones before it, so a species whose chain ends at a later
 * entry ends up after one whose chain ended earlier — `Chem.NO` (last merged by
 * entry 1) ahead of `Chem.O3` (last merged by entry 2) in the document above.
 * Inserting at the consumed equation's slot instead would freeze both at Chem's
 * original declaration order and disagree with every other binding.
 *
 * An equation whose dependent variable names no component of this document stays
 * where it is; there is no bag to move it to.
 */
function reattributeMergedEquations(
  components: Record<string, ComponentSystem>,
  aName: string,
  mergedPositions: Set<number>,
): void {
  if (mergedPositions.size === 0) return
  const a = components[aName]
  const kept: FlattenedEquation[] = []
  const moved: Array<[string, FlattenedEquation]> = []
  a.equations.forEach((eq, i) => {
    let owner: string | undefined
    if (mergedPositions.has(i)) {
      const dep = lhsDependentVar(eq.lhs)
      if (dep !== undefined) {
        owner = dep.includes('.') ? dep.slice(0, dep.indexOf('.')) : dep
        if (derivativeNode(eq.lhs) !== undefined && Object.hasOwn(components, owner)) {
          makeState(components[owner], dep)
        }
      }
    }
    if (
      owner === undefined ||
      owner === aName ||
      !Object.prototype.hasOwnProperty.call(components, owner)
    ) {
      kept.push(eq)
    } else {
      moved.push([owner, eq])
    }
  })
  if (moved.length === 0) return
  a.equations = kept
  for (const [owner, eq] of moved) components[owner].equations.push(eq)
}

/** `table`, a component's states or observeds, in the order they are declared. */
function inDeclaredOrder(comp: ComponentSystem, table: FlattenedVariableMap): FlattenedVariableMap {
  return Object.fromEntries(
    comp.declaredUnknowns
      .filter((name) => Object.hasOwn(table, name))
      .map((name) => [name, table[name]]),
  )
}

/**
 * File an observed as a state, at its declared place (esm-libraries-spec §4.7.5
 * step 4): a merge gave its definition a derivative.
 */
function makeState(comp: ComponentSystem, name: string): void {
  if (!Object.hasOwn(comp.observed, name)) return
  const isNew = !Object.hasOwn(comp.stateVars, name)
  comp.stateVars[name] = { ...comp.observed[name], type: 'state' }
  delete comp.observed[name]
  if (isNew) comp.stateVars = inDeclaredOrder(comp, comp.stateVars)
}

/**
 * Rewrite every reference to a merged-away dependent variable, EVERYWHERE.
 *
 * Applied after an `operator_compose` renaming match folds `B.x` into `A.y`: the
 * two spellings named one quantity, only `A.y` still exists, so every equation
 * side in the whole document is rewritten off the dead name. An observed
 * variable's defining expression is one of those equations (it is not carried on
 * the {@link FlattenedVariable} record), so this covers it too.
 */
function retargetMergedNames(
  components: Record<string, ComponentSystem>,
  renames: Record<string, string>,
): void {
  if (Object.keys(renames).length === 0) return
  for (const comp of Object.values(components)) {
    comp.equations = comp.equations.map((eq) =>
      mapContributions(eq, (e) => renameNames(e, renames), renameNames(eq.lhs, renames)),
    )
    // A variable's `update` rules and its `lb` / `ub` are NOT equations — they
    // are carried on the VARIABLE — so no equation walk reaches them. A
    // parameter that refreshes from `B.x`, or a bound naming it, would otherwise
    // read a state the flattened system no longer declares (CONFORMANCE_SPEC
    // §5.35, esm-libraries-spec §4.7.5).
    const rename = (expr: Expression): Expression => renameNames(expr, renames)
    for (const table of [comp.stateVars, comp.parameters, comp.observed]) {
      for (const [name, variable] of Object.entries(table)) {
        const next = mapVariableBounds(renameVariableUpdates(variable, renames), rename)
        if (next !== variable) table[name] = next
      }
    }
  }
}

/** A variable's `update` rules, off the names a merge deleted. */
function renameVariableUpdates(
  variable: FlattenedVariable,
  renames: Record<string, string>,
): FlattenedVariable {
  if (variable.update === undefined) return variable
  const update = mapUpdateExpressions(variable.update, (expr) => renameNames(expr, renames))
  return update === variable.update ? variable : { ...variable, update }
}

/**
 * A variable with its `lb` / `ub` passed through `rewrite`, the same rewrite a
 * coupling step applies to equation sides (esm-libraries-spec §4.7.5, "Bounds
 * follow the renaming"). Returns `variable` itself when neither bound changes.
 */
function mapVariableBounds(
  variable: FlattenedVariable,
  rewrite: (expr: Expression) => Expression,
): FlattenedVariable {
  let out = variable
  for (const side of ['lb', 'ub'] as const) {
    const bound = variable[side]
    if (bound === undefined) continue
    const next = rewrite(bound)
    if (next === bound) continue
    if (out === variable) out = { ...variable }
    out[side] = next
  }
  return out
}

/**
 * Resolve a `couple` connector by injecting source / sink terms: each connector
 * equation maps `from` (already a scoped reference) to `to` with one of three
 * transforms, appended to / multiplied with / replacing the target's RHS.
 *
 * `index` is the entry's position in the expanded coupling sequence: the
 * expression a connector writes is authored by the entry, so its contribution
 * carries `{ coupling: index }` (§4.7.5 provenance table). `additive` appends
 * that contribution; `multiplicative` collapses the existing list and the factor
 * into one contribution whose origins are the union; `replacement` replaces the
 * list.
 *
 * `additive` and `multiplicative` act on the LAST `D(to)` equation and are
 * refused when there is none; `replacement` turns the LAST equation that
 * defines `to`, bare or indexed (§6.3.1), into `to ~ expression` (or adds `to ~ expression` to the component that declares an
 * unknown with no defining equation) and is refused when `to` has a `D(to)`
 * equation, is a parameter, names nothing, or is mentioned by an implicit
 * equation (§10.3, §4.7.2).
 */
function applyCouple(
  components: Record<string, ComponentSystem>,
  entry: CouplingEntry,
  index: number,
  independent: string,
): void {
  const connector = (entry as unknown as { connector?: { equations?: unknown[] } }).connector
  const connectorEquations = connector?.equations
  if (connectorEquations === undefined || connectorEquations.length === 0) return

  // The last TENDENCY (`D(x)`) of each target and its last definition
  // (`x ~ g`, or the indexed `x[i] ~ g`). `additive` and `multiplicative` are defined against the ODE RHS
  // (§10.3, §4.7.2), so they read the first map even when a bare `x ~ g` comes
  // later; `replacement` reads the second.
  const tendencies = new Map<string, [string, number]>()
  const definitions = new Map<string, [string, number]>()
  const replacements = connectorEquations.some(
    (eq) => (eq as { transform?: string }).transform === 'replacement',
  )
  const owners = new Map<string, ComponentSystem>()
  const implicitReads = new Set<string>()
  // Components a replacement gave a new observed.
  const promoted = new Set<ComponentSystem>()
  for (const [sysName, comp] of Object.entries(components)) {
    if (replacements) {
      for (const name of [...Object.keys(comp.stateVars), ...Object.keys(comp.observed)]) {
        if (!owners.has(name)) owners.set(name, comp)
      }
    }
    comp.equations.forEach((eq, i) => {
      const target = derivativeTarget(eq.lhs)
      const defined = baseVariableName(eq.lhs)
      if (target !== undefined) tendencies.set(target, [sysName, i])
      else if (defined !== undefined) definitions.set(defined, [sysName, i])
      else if (replacements && isImplicitLhs(eq.lhs)) {
        for (const name of unboundNames(eq.lhs)) implicitReads.add(name)
        for (const name of unboundNames(eq.rhs)) implicitReads.add(name)
      }
    })
  }

  for (const [j, raw] of connectorEquations.entries()) {
    const ceq = raw as { to?: string; from?: string; transform?: string; expression?: Expression }
    if (ceq.expression !== undefined) {
      refuseBareNames(
        ceq.expression,
        `/coupling/${index}/connector/equations/${j}/expression`,
        'couple connector expression',
        independent,
      )
    }
    const target = ceq.to
    if (target === undefined) continue
    const transform = ceq.transform || 'additive'
    const expression: Expression =
      ceq.expression !== undefined ? ceq.expression : (ceq.from as Expression)
    const authored: Contribution = { expr: expression, origins: [{ coupling: index }] }

    if (transform === 'replacement') {
      // The component that declares `to` as an unknown (a state or an
      // observed); a parameter or an undeclared name has none.
      const owner = owners.get(target)
      if (tendencies.has(target) || owner === undefined) {
        throw new CoupleReplacementNotAlgebraicError(
          `couple connector 'replacement' transform targets '${target}', which is ` +
            `not an unknown without a tendency, so it has no algebraic value to ` +
            `replace (esm-spec §10.3).`,
        )
      }
      if (implicitReads.has(target)) {
        throw new CoupleReplacementNotAlgebraicError(
          `couple connector 'replacement' transform targets '${target}', which an ` +
            `implicit equation (one whose left side is not a bare name, D, ic, index ` +
            `or faq) mentions; which unknown that equation determines cannot be read ` +
            `from its syntax, so '${target}' could be defined twice (esm-spec §10.3).`,
        )
      }
      // The definition the replacement writes has a bare left side, so its
      // target is an observed alone, arrayed or not, as an authored one is.
      if (Object.hasOwn(owner.stateVars, target)) {
        owner.observed[target] = { ...owner.stateVars[target], type: 'observed' }
        delete owner.stateVars[target]
        promoted.add(owner)
      }
      const definition = definitions.get(target)
      if (definition === undefined) {
        owner.equations.push({
          lhs: target,
          rhs: expression,
          sourceSystem: owner.name,
          contributions: [authored],
        })
        definitions.set(target, [owner.name, owner.equations.length - 1])
        continue
      }
      const [sysName, i] = definition
      const comp = components[sysName]
      comp.equations[i] = { ...equationFrom(comp.equations[i], [authored]), lhs: target }
      continue
    }

    const tendency = tendencies.get(target)
    if (tendency === undefined) {
      const message =
        `couple connector '${transform}' transform targets '${target}', which has ` +
        `no tendency (D(${target})) to change (esm-spec §10.3). To set a parameter ` +
        `from another system, use a variable_map entry (esm-spec §10.4) instead.`
      throw transform === 'multiplicative'
        ? new CoupleMultiplicativeNoTendencyError(message)
        : new CoupleAdditiveNoTendencyError(message)
    }
    const [sysName, i] = tendency
    const comp = components[sysName]
    const existing = comp.equations[i]
    const contributions: Contribution[] =
      transform === 'multiplicative'
        ? [
            {
              expr: multiplyExprs(foldContributions(contributionsOf(existing)), expression),
              origins: unionOrigins(contributionsOf(existing), { coupling: index }),
            },
          ]
        : [...contributionsOf(existing), authored]
    comp.equations[i] = equationFrom(existing, contributions)
  }

  // Document order (§4.7.5 step 4): a new observed takes its declared place.
  for (const comp of promoted) comp.observed = inDeclaredOrder(comp, comp.observed)
}

/**
 * Left-side ops that make an equation EXPLICIT (esm-spec §10.3): a tendency,
 * an initial condition, an indexed element and an aggregate cell each say which
 * name the equation determines. A bare name does too.
 */
const EXPLICIT_LHS_OPS: ReadonlySet<string> = new Set(['D', 'ic', 'index', 'faq'])

/** Whether the left side leaves the solved-for name implicit (esm-spec §10.3). */
function isImplicitLhs(lhs: Expression): boolean {
  if (typeof lhs === 'string') return false
  const op = typeof lhs === 'object' && lhs !== null ? (lhs as { op?: unknown }).op : undefined
  return typeof op !== 'string' || !EXPLICIT_LHS_OPS.has(op)
}

/**
 * Refuse a bare (undotted) name in a coupling-entry expression — a
 * `variable_map` Expression transform (esm-spec §10.4) or a `couple` connector
 * expression (§10.3). Every name such an expression reads MUST be fully scoped;
 * only the loop symbols it binds and the independent variable are exempt, so
 * any other bare name names nothing in the flattened system.
 */
function refuseBareNames(
  expr: Expression,
  pointer: string,
  context: string,
  independent: string,
  details: Record<string, unknown> = {},
): void {
  for (const name of [...unboundNames(expr)].sort()) {
    if (name.includes('.') || name === independent) continue
    throw new FlattenError(
      `${pointer}: ${context} reads '${name}', which is not fully scoped (\`System.var\`), ` +
        `not a loop symbol the expression binds, and not the independent variable ` +
        `'${independent}' (esm-spec §10.3, §10.4)`,
      ERROR_CODES.UNDEFINED_VARIABLE,
      { pointer, ...details, variable: name },
    )
  }
}

/**
 * Resolve a `variable_map` whose `transform` is an Expression (esm-spec
 * §10.4/§10.5).
 *
 * It promotes like `param_to_var` — the target parameter is removed — but
 * consumer references to the target are NOT substituted. Instead the target
 * becomes an OBSERVED variable named exactly `to`, whose defining equation is the
 * transform expression VERBATIM: every reference inside an expression transform
 * is fully scoped (checked here), so no namespacing applies.
 */
function applyVariableMapExpression(
  components: Record<string, ComponentSystem>,
  entry: CouplingEntry,
  index: number,
  independent: string,
): void {
  const e = entry as unknown as { from: string; to: string; transform: Expression }
  const pointer = `/coupling/${index}/transform`
  if (!exprReferencesVar(e.transform, e.from)) {
    throw new FlattenError(
      `${pointer}: variable_map expression transform mapping '${e.from}' -> '${e.to}' does not ` +
        `reference its source variable '${e.from}' (esm-spec §10.4)`,
      ERROR_CODES.VARIABLE_MAP_TRANSFORM_MISSING_FROM,
      { pointer, from: e.from, to: e.to },
    )
  }
  refuseBareNames(
    e.transform,
    pointer,
    `variable_map expression transform mapping '${e.from}' -> '${e.to}'`,
    independent,
    { from: e.from, to: e.to },
  )

  let targetComp: ComponentSystem | undefined
  let removed: FlattenedVariable | undefined
  for (const comp of Object.values(components)) {
    const popped = comp.parameters[e.to]
    if (popped === undefined) continue
    delete comp.parameters[e.to]
    if (removed === undefined) {
      removed = popped
      targetComp = comp
    }
  }
  if (targetComp === undefined) targetComp = components[e.to.slice(0, e.to.indexOf('.'))]
  if (targetComp === undefined) return

  const observed: FlattenedVariable = {
    name: e.to,
    type: 'observed',
    sourceSystem: removed?.sourceSystem ?? targetComp.name,
  }
  if (removed?.units !== undefined) observed.units = removed.units
  if (removed?.description !== undefined) observed.description = removed.description
  if (removed?.shape !== undefined) observed.shape = [...removed.shape]
  // The target stays in the flattened system under its own name, so its
  // bounds stay with it (esm-spec §6.3.2).
  if (removed?.lb !== undefined) observed.lb = removed.lb
  if (removed?.ub !== undefined) observed.ub = removed.ub
  targetComp.observed[e.to] = observed
  // The coupling entry authored this definition (§4.7.5 provenance table).
  const origin = bareApplication(entry, 'transform')
  const authored: Contribution = { expr: e.transform, origins: [{ coupling: index }] }
  const definition: FlattenedEquation = {
    lhs: e.to,
    rhs: e.transform,
    sourceSystem: targetComp.name,
    contributions: [markBareApplication(authored, 'expr', origin)],
  }
  targetComp.equations.push(markBareApplication(definition, 'rhs', origin))
}

type VariableMapBinding = { source: string; value: Expression }

/**
 * Substitute the target parameter with the source variable.
 *
 * A named transform removes the target when the source has another name.
 * A data-fed source may inherit the target's shape for `param_to_var`,
 * `conversion_factor`, or the empty/absent transform (esm-libraries-spec §4.7.3).
 * The source keeps its other declaration fields.
 */
function applyVariableMap(
  components: Record<string, ComponentSystem>,
  entry: CouplingEntry,
  index: number,
  shapeless: ReadonlySet<string>,
  replaced: Map<string, VariableMapBinding>,
  independent: string,
): void {
  const e = entry as unknown as {
    from?: string
    to?: string
    transform?: string | ExpressionNode
    factor?: number
  }
  const fromVar = e.from
  const toVar = e.to
  if (fromVar === undefined || toVar === undefined || fromVar === '' || toVar === '') return
  if (e.transform !== undefined && !isNamedTransform(entry, e.transform)) {
    applyVariableMapExpression(components, entry, index, independent)
    return
  }

  const factor = e.factor ?? 1
  if (fromVar === toVar && factor === 1) return

  // Resolve a source removed by an earlier mapping, preserving its scales.
  let source = fromVar
  let src: Expression = source
  for (let binding = replaced.get(source); binding !== undefined; binding = replaced.get(source)) {
    src = substitute(src, { [source]: binding.value }) as Expression
    source = binding.source
  }
  if (source === toVar && fromVar !== toVar) {
    throw new FlattenError(`variable_map: cyclic chain through '${source}' has no surviving source`)
  }
  if (factor !== 1) src = { op: '*', args: [factor, src] }
  const bindings = { [toVar]: src }

  const joinRenames = { [toVar]: source }
  const rewrite = (expr: Expression): Expression =>
    renameJoinNames(substitute(expr, bindings) as Expression, joinRenames)
  // A substitution changes an INPUT of a term, not its author: it applies inside
  // each contribution and adds no origin (§4.7.5 provenance table).
  for (const comp of Object.values(components)) {
    comp.equations = comp.equations.map((eq) =>
      mapContributions(eq, rewrite, substitute(eq.lhs, bindings) as Expression),
    )
    // A bound naming the target follows the same replacement: `from` for
    // `param_to_var`, the scaled expression for a factor (esm-libraries-spec
    // §4.7.5, "Bounds follow the renaming").
    for (const table of [comp.stateVars, comp.parameters, comp.observed]) {
      for (const [name, variable] of Object.entries(table)) {
        const next = mapVariableBounds(variable, rewrite)
        if (next !== variable) table[name] = next
      }
    }
  }

  if (fromVar === toVar) return
  const transform = typeof e.transform === 'string' ? e.transform.toLowerCase() : ''
  for (const comp of Object.values(components)) {
    const target = comp.parameters[toVar]
    if (target === undefined) continue
    delete comp.parameters[toVar]
    replaced.set(toVar, { source, value: src })
    if (['param_to_var', 'conversion_factor', ''].includes(transform)) {
      carryDataFedSourceShape(components, source, toVar, target, shapeless)
    }
  }
}

/**
 * Give a shapeless data-fed source its shaped target's shape, or refuse a source
 * whose shape is not the target's (esm-libraries-spec §4.7.3).
 *
 * The source survives the edge as its own declaration — units, default,
 * `update`. When the removed `target` is shaped and the source is a data-fed
 * parameter, the rewritten equations index the source with the target's
 * indices:
 *
 *  - a source that DECLARES NO `shape` (`shapeless` holds its scoped name) takes
 *    the target's. Every further edge from it must name a target of that same
 *    shape, so one shapeless source feeding two targets of different shapes is
 *    refused whichever entry comes first;
 *  - a source that declares a `shape` — `[]`, a scalar buffer, included — keeps
 *    it, and it must equal the target's.
 */
function carryDataFedSourceShape(
  components: Record<string, ComponentSystem>,
  fromVar: string,
  toVar: string,
  target: FlattenedVariable,
  shapeless: ReadonlySet<string>,
): void {
  const targetShape = target.shape ?? []
  if (targetShape.length === 0) return
  for (const comp of Object.values(components)) {
    const source = comp.parameters[fromVar]
    if (source === undefined) continue
    if (!isDataFed(source)) return
    const sourceShape = source.shape ?? []
    if (shapeless.has(fromVar) && sourceShape.length === 0) {
      comp.parameters[fromVar] = { ...source, shape: [...targetShape] }
      return
    }
    const same =
      sourceShape.length === targetShape.length && sourceShape.every((d, i) => d === targetShape[i])
    if (same) return
    const fmt = (shape: readonly unknown[]): string => JSON.stringify(shape)
    const why = shapeless.has(fromVar)
      ? `declares no shape and took ${fmt(sourceShape)} from an earlier param_to_var target, ` +
        `but this target declares ${fmt(targetShape)}. A shapeless data-fed source takes its ` +
        'shape from the targets it replaces, so they must all declare the same one'
      : `declares shape ${fmt(sourceShape)}, but the target it replaces declares ` +
        `${fmt(targetShape)}. The source survives with its own declaration and the rewritten ` +
        'equations index it the way the target was declared, so the two must be equal; ' +
        `declare '${fromVar}' with shape ${fmt(targetShape)}, or with no shape to take the target's`
    throw new VariableMapShapeConflictError(
      `variable_map(${fromVar} -> ${toVar}): the data-fed source '${fromVar}' ${why} ` +
        '(esm-libraries-spec §4.7.3).',
    )
  }
}

/**
 * The scoped names of every data-fed parameter that declares no `shape`.
 *
 * Absent and `[]` differ here, and only here: `[]` declares a scalar buffer,
 * while an absent `shape` takes that of the `param_to_var` target the parameter
 * replaces (esm-libraries-spec §4.7.3, esm-spec §8.5.1). The flattened tables
 * do not keep the difference, so it is read off the declarations.
 */
function dataFedWithoutShape(file: EsmFile): Set<string> {
  const names = new Set<string>()
  const consider = (scoped: string, v: { shape?: unknown; update?: unknown }): void => {
    if (v.shape !== undefined && v.shape !== null) return
    const rules = updateRules(v.update as ModelVariable['update'])
    if (rules.some((r) => r.kind === 'data' && (r as { from?: unknown }).from !== undefined)) {
      names.add(scoped)
    }
  }
  const walkModel = (model: Model, scope: string): void => {
    for (const [name, v] of Object.entries(model.variables ?? {})) {
      if (v?.type === 'parameter') consider(`${scope}.${name}`, v)
    }
    for (const [name, sub] of Object.entries(model.subsystems ?? {})) {
      if (sub === null || typeof sub !== 'object' || isSubsystemRef(sub)) continue
      walkModel(sub as Model, `${scope}.${name}`)
    }
  }
  const walkReactions = (rs: ReactionSystem, scope: string): void => {
    for (const [name, p] of Object.entries(rs.parameters ?? {})) {
      consider(`${scope}.${name}`, p as { shape?: unknown; update?: unknown })
    }
    for (const [name, sub] of Object.entries(reactionSubsystems(rs))) {
      walkReactions(sub, `${scope}.${name}`)
    }
  }
  for (const [name, model] of Object.entries(file.models ?? {})) {
    if (!isSubsystemRef(model)) walkModel(model as Model, name)
  }
  for (const [name, rs] of Object.entries(file.reaction_systems ?? {})) {
    if (!isSubsystemRef(rs)) walkReactions(rs as ReactionSystem, name)
  }
  return names
}

/**
 * True iff `v` carries a `kind: "data"` update with a `from` binding (esm-spec
 * §5.4) — the rule {@link dataSourceFields} lowers to a `LoaderField`, so the two agree on
 * which parameters are data-fed.
 */
function isDataFed(v: FlattenedVariable): boolean {
  return updateRules(v.update).some(
    (rule) => rule.kind === 'data' && (rule as { from?: unknown }).from !== undefined,
  )
}

// ---------------------------------------------------------------------------
// Assembly
// ---------------------------------------------------------------------------

function collectComponents(file: EsmFile): {
  components: Record<string, ComponentSystem>
  sourceSystems: string[]
} {
  const components: Record<string, ComponentSystem> = {}
  const sourceSystems: string[] = []
  const dataSources = (file.data_sources ?? {}) as Record<string, DataSource>

  const coordinates = documentCoordinates(file)
  const models = Object.entries(file.models ?? {}).filter(([, m]) => !isSubsystemRef(m)) as [
    string,
    Model,
  ][]
  const dotted = dottedTargets(models)
  for (const [name, model] of models) {
    components[name] = collectModel(model, name, dataSources, coordinates, dotted)
    sourceSystems.push(name)
  }
  for (const [name, rs] of Object.entries(file.reaction_systems ?? {})) {
    if (isSubsystemRef(rs)) continue
    components[name] = collectReactionSystem(rs as ReactionSystem, name, dataSources, coordinates)
    sourceSystems.push(name)
  }
  return { components, sourceSystems }
}

/**
 * Apply the file's coupling entries to `components` in place.
 *
 * `operator_compose` runs FIRST so its placeholder expansion and merge happen
 * before any `variable_map` substitution rewrites the dependent variable names
 * out from under it.
 */
function applyCouplings(
  file: EsmFile,
  components: Record<string, ComponentSystem>,
  metadata: FlattenMetadata,
  entries: CouplingEntry[],
): Intermediates {
  const composes: CouplingEntry[] = []
  // `couple` and `variable_map` entries keep their position in the expanded
  // sequence: it is the `{ coupling: k }` origin of every expression they author
  // (§4.7.5 provenance table).
  const couples: Array<[number, CouplingEntry]> = []
  const varMaps: Array<[number, CouplingEntry]> = []

  for (const [index, entry] of entries.entries()) {
    const e = entry as unknown as Record<string, unknown>
    switch (entry.type) {
      case 'operator_compose':
        composes.push(entry)
        break
      case 'couple':
        couples.push([index, entry])
        break
      case 'variable_map':
        varMaps.push([index, entry])
        break
      case 'callback':
        metadata.callbacks.push(String(e.callback_id ?? '?'))
        break
      default:
        if ((entry as { type: string }).type === 'operator_apply') {
          metadata.operatorApplies.push(String(e.operator ?? '?'))
        }
        break
    }
    metadata.couplingRules.push(describeCoupling(entry))
  }

  // Endpoint preflight, against the PRE-coupling tables: an `operator_compose`
  // `translate` merge (§10.2) legitimately consumes one of two spellings of a
  // quantity, so checking after it ran would flag a well-formed endpoint.
  const operators = new OperatorModels(file, components, composes)
  let intermediates = intermediatesOf(operators)
  checkVariableMapEndpoints(
    components,
    varMaps.map(([, vm]) => vm),
    intermediates.inInstanceScope,
  )
  checkTranslateEndpoints(components, composes)

  // An edge from one operator model's intermediate into a parameter of another
  // composed onto the same system is read per state, like a read by name
  // (esm-spec §6.4), so it is applied before there are instances.
  const independent = file.domain?.independent_variable ?? 't'
  const shapeless = dataFedWithoutShape(file)
  const replaced = new Map<string, VariableMapBinding>()
  const applied = new Set<CouplingEntry>()
  for (;;) {
    const joined = varMaps.filter(([, vm]) => !applied.has(vm) && operators.joins(vm))
    if (joined.length === 0) break
    for (const [index, vm] of joined) {
      applyVariableMap(components, vm, index, shapeless, replaced, independent)
      applied.add(vm)
      const { to = '' } = vm as { to?: string }
      declareObserved(file, components[to.split('.', 1)[0]!]!, to)
    }
    operators.findDependent()
  }
  intermediates = intermediatesOf(operators)

  // The document-wide merge map: every state spelling an `operator_compose`
  // renaming match has DELETED, mapped onto the survivor (issue #230). It
  // accumulates across the `operator_compose` pass and is applied to the by-name
  // endpoints of every entry that has not run yet, so an entry naming a
  // merged-away spelling resolves to the survivor instead of dangling.
  const mergedRenames: Record<string, string> = {}

  const indexSets = (file.index_sets ?? {}) as Record<string, unknown>
  const instances = metadata.placeholderInstances
  const unmatched = new Set(
    [...intermediates.dependent].flatMap(([operator, names]) =>
      names.filter((name) => Object.hasOwn(components[operator]!.observed, name)),
    ),
  )
  for (const oc of composes) refuseTranslatedUnknown(oc, intermediates)
  const expanded = new Set<string>()
  for (const oc of composes) {
    const made = expandOperatorComposePlaceholders(operators, oc, expanded)
    Object.assign(instances, made)
    Object.values(made).forEach((names) => names.forEach((name) => unmatched.add(name)))
    const merged = applyOperatorCompose(components, oc, mergedRenames, indexSets, unmatched)
    composeRenames(mergedRenames, merged)
    const moved = renameInstanceScopes(operators, instances, merged)
    Object.values(moved).forEach((name) => unmatched.add(name))
    composeRenames(mergedRenames, moved)
  }
  // What no entry found a state for exists zero times. It goes only now: until
  // here it takes part in the matching, whose report names `_var`, and a later
  // entry may still find it a state.
  for (const oc of composes) {
    const [a, b] = composedPair(components, oc) ?? []
    if (a !== undefined && b !== undefined && !expanded.has(b.name)) {
      expanded.add(b.name)
      Object.assign(instances, expandOntoStates(operators, a, b, []))
    }
  }
  // The authored name names the instance when there is exactly one.
  const only = Object.fromEntries(
    Object.entries(instances)
      .filter(([, names]) => names.length === 1)
      .map(([name, names]) => [name, names[0]!]),
  )
  renameInstances(components, only)
  composeRenames(mergedRenames, only)
  Object.assign(metadata.mergedVariableRenames, mergedRenames)
  checkInstanceReferences(components, entries, applied, metadata, intermediates)

  for (const [index, cp] of couples) {
    applyCouple(components, retargetPendingEntry(cp, mergedRenames), index, independent)
  }

  for (const [index, vm] of varMaps) {
    if (applied.has(vm)) continue
    const resolved = retargetPendingEntry(vm, mergedRenames)
    applyVariableMap(components, resolved, index, shapeless, replaced, independent)
  }
  return intermediates
}

/**
 * Resolution preflight for every `variable_map` entry: each endpoint must name
 * a state, parameter or observed the collected system carries, under its FULL
 * dot path (esm-spec §4.6).
 *
 * Until it existed both halves failed silently. `applyVariableMap` substitutes
 * `to` -> `from` whether or not either name binds, and its promotion step
 * `continue`s past a `to` that is not in `comp.parameters`. An endpoint
 * resolving to nothing therefore produced a flattened system indistinguishable
 * from one where the coupling had been applied and had simply had no effect:
 * the target keeps its declared default, and — when it is the SOURCE that
 * resolves to nothing — every rewritten consumer reads a name no table binds.
 *
 * No exemption for a `from` whose owner is a `data_sources` key: a data source
 * is not a coupling endpoint (esm-spec §8), so a field it serves is reached
 * through the data-fed parameter that names it in `update.from`.
 *
 * Deliberately NOT checked: whether a promoting transform's `to` is a PARAMETER
 * rather than an unknown. `tests/valid/scoped_refs_coupling.esm` maps
 * `param_to_var` onto a declared unknown, and tightening that is a separate
 * question from whether the endpoint resolves at all.
 *
 * Throws a bare `FlattenError` rather than a new exported subclass:
 * `api-surface.json` is the cross-binding record of what every binding
 * exports, and adding a name there is a five-binding contract change. The code
 * is the EXISTING `unresolved_scoped_ref` — this is that condition, at the
 * coupling-entry site (§7.1.2, §4.9.5) — not a new registry entry. It is also
 * what `tests/coupling_libraries/expected_errors.json` already expects from
 * flatten for a mis-bound coupling-library edge, whose expanded endpoint
 * resolves to nothing for exactly this reason.
 */
function checkVariableMapEndpoints(
  components: Record<string, ComponentSystem>,
  varMaps: CouplingEntry[],
  inInstanceScope: (name: string) => boolean,
): void {
  const declared = new Set<string>()
  for (const comp of Object.values(components)) {
    for (const name of Object.keys(comp.stateVars)) declared.add(name)
    for (const name of Object.keys(comp.parameters)) declared.add(name)
    for (const name of Object.keys(comp.observed)) declared.add(name)
  }
  for (const entry of varMaps) {
    const e = entry as unknown as { from?: string; to?: string }
    const fromVar = e.from ?? ''
    const toVar = e.to ?? ''
    const sides: Array<[string, string]> = [
      ['from', fromVar],
      ['to', toVar],
    ]
    for (const [side, endpoint] of sides) {
      // An instance is not made yet; `checkInstanceReferences` checks it.
      if (endpoint === '' || declared.has(endpoint) || inInstanceScope(endpoint)) continue
      throw new FlattenError(
        `variable_map(${fromVar} -> ${toVar}): the '${side}' endpoint '${endpoint}' resolves ` +
          'to no variable, parameter or observed in the flattened system (esm-spec §4.6, ' +
          '§10.4). A scoped reference walks EVERY dot-separated segment, so a subsystem ' +
          "endpoint is spelled '<Model>.<Subsystem>.<name>'.",
        ERROR_CODES.UNRESOLVED_SCOPED_REF,
      )
    }
  }
}

/**
 * Resolution preflight for every `operator_compose` `translate` endpoint
 * (esm-spec §10.2, "Every endpoint names a variable"): once qualified, each key
 * and each value must name a variable, species or parameter the collected
 * system carries; only a value of `_var` or `B._var` is exempt. Ignored, a
 * misspelled endpoint makes an entry that matches nothing indistinguishable
 * from one never written. Runs against the PRE-coupling tables, like
 * {@link checkVariableMapEndpoints}, and after `coupling_import` expansion, so a
 * library's substituted endpoints are checked here.
 */
function checkTranslateEndpoints(
  components: Record<string, ComponentSystem>,
  composes: CouplingEntry[],
): void {
  const declares = (name: string): boolean => {
    const root = name.split('.', 1)[0]
    if (!Object.hasOwn(components, root)) return false
    const comp = components[root]
    return (
      Object.hasOwn(comp.stateVars, name) ||
      Object.hasOwn(comp.parameters, name) ||
      Object.hasOwn(comp.observed, name)
    )
  }
  for (const entry of composes) {
    const [endpoint] = unresolvedTranslateEndpoints(entry, declares)
    if (endpoint === undefined) continue
    const systems = (entry as unknown as { systems?: string[] }).systems ?? []
    throw new FlattenError(
      `operator_compose(${systems.join(', ')}): the translate endpoint '${endpoint}' ` +
        'names no variable, species or parameter of the document (esm-spec §10.2).',
      ERROR_CODES.UNRESOLVED_SCOPED_REF,
      { reference: endpoint },
    )
  }
}

/** Assemble the final system from the per-component pieces. */
function assembleSystem(
  file: EsmFile,
  components: Record<string, ComponentSystem>,
  metadata: FlattenMetadata,
): FlattenedSystem {
  const combined = newComponent('')
  for (const comp of Object.values(components)) mergeComponent(combined, comp)

  const flat: FlattenedSystem = {
    independentVariables: ['t'],
    stateVariables: { ...combined.stateVars },
    parameters: { ...combined.parameters },
    observedVariables: { ...combined.observed },
    algebraicVariables: {},
    brownianParameters: {},
    discreteParameters: {},
    equations: [],
    continuousEvents: [],
    discreteEvents: [],
    domain: null,
    metadata,
    indexSets: { ...((file.index_sets ?? {}) as Record<string, unknown>) },
    templateRegistry: {},
    fieldIcs: [],
    initializationEquations: [],
    loaderFields: [...combined.loaderFields],
    liftedShapes: {},
    systemKind: 'ode',
  }

  const seenLhs: Record<string, FlattenedEquation> = {}
  for (const eq of combined.equations) {
    const dep = lhsDependentVar(eq.lhs)
    // Array-op equations may legitimately define different index subsets of one
    // state variable (stencil interior + BCs, block-assembled makearray), so the
    // scalar-only dedup check is skipped for them.
    const isArrayEq = hasArrayOp(eq.lhs) || hasArrayOp(eq.rhs)
    if (dep !== undefined && !isArrayEq) {
      const existing = seenLhs[dep]
      if (existing !== undefined) {
        if (JSON.stringify(existing.rhs) !== JSON.stringify(eq.rhs)) {
          // A SINGLE source system authoring two equations with the same scalar
          // LHS expressed an algebraic constraint on purpose (K = f(T) AND
          // K = [H+][OH-]); structural simplification resolves which equation
          // defines which variable. A CROSS-system conflict is an error.
          if (
            existing.sourceSystem !== eq.sourceSystem &&
            !(hasArrayOp(existing.lhs) || hasArrayOp(existing.rhs))
          ) {
            throw new ConflictingDerivativeError(
              `Two systems define non-additive equations for variable '${dep}': ` +
                `${existing.sourceSystem} vs ${eq.sourceSystem}`,
            )
          }
        } else {
          continue
        }
      }
      seenLhs[dep] = eq
    }
    flat.equations.push(eq)
  }
  return flat
}

// ---------------------------------------------------------------------------
// Events, domain, independent variables
// ---------------------------------------------------------------------------

function namespaceEventAffects(
  affects: AffectEquation[] | undefined,
  varToNamespaced: Record<string, string>,
): AffectEquation[] {
  return (affects ?? []).map((affect) => {
    const lhs = varToNamespaced[affect.lhs] ?? affect.lhs
    return { lhs, rhs: namespaceEventExpr(affect.rhs, varToNamespaced) }
  })
}

function namespaceEventExpr(expr: Expression, renames: Record<string, string>): Expression {
  return namespaceExpr(expr, '', NO_BOUND, undefined, undefined, NO_BOUND, renames)
}

/**
 * A `condition` trigger's `expression` names variables, so it is rewritten like
 * an affect's RHS. The `periodic` and `preset_times` kinds carry a time or a
 * list of times and are pure data. Mirrors Python
 * `flatten._namespace_event_trigger`.
 */
function namespaceEventTrigger(
  trigger: DiscreteEventTrigger,
  varToNamespaced: Record<string, string>,
): DiscreteEventTrigger {
  if (trigger.type !== 'condition') return trigger
  return { ...trigger, expression: namespaceEventExpr(trigger.expression, varToNamespaced) }
}

/**
 * Collect the file's events, resolving references in their declaring scopes.
 */
function namespaceEvents(file: EsmFile, flat: FlattenedSystem, intermediates: Intermediates): void {
  const varToNamespaced: Record<string, string> = {}
  const instances = new Set(Object.values(flat.metadata.placeholderInstances).flat())
  const several = severalInstances(flat.metadata.placeholderInstances)
  const checkEvent = (
    event: ContinuousEvent | DiscreteEvent,
    owner: string,
    scope: Record<string, string>,
  ): void => {
    if (Object.keys(flat.metadata.placeholderInstances).length === 0) return
    const {
      conditions = [],
      trigger,
      affects,
      affect_neg: negative,
    } = event as Partial<ContinuousEvent & DiscreteEvent>
    const authored = namesRead(
      ...conditions,
      trigger?.type === 'condition' ? trigger.expression : undefined,
      ...[...(affects ?? []), ...(negative ?? [])].flatMap(({ lhs, rhs }) => [lhs, rhs]),
    )
    const reader = `the event '${event.name ?? 'unnamed'}'`
    refuseNotRepeated(authored, several, owner, reader)
    const names = new Set([...authored].map((name) => renamed(scope, name)))
    refuseUnknownInstance(names, flat.metadata, intermediates, reader)
  }
  const bind = (from: string, to: string): void => {
    if (!Object.prototype.hasOwnProperty.call(varToNamespaced, from)) varToNamespaced[from] = to
  }
  for (const name of [...Object.keys(flat.stateVariables), ...Object.keys(flat.parameters)]) {
    bind(name.slice(name.lastIndexOf('.') + 1), name)
  }

  // An `operator_compose` renaming match DELETED spellings before this ran
  // (§4.7.1 step 4), and the tables above no longer carry them — so an event
  // naming a merged-away state matches nothing here and is left holding a
  // reference to a variable the flattened system does not declare. An affect
  // writing to an unknown the system never declares is a silent wrong answer
  // rather than a refusal, which is what makes this the sharpest of the
  // rename's reach surfaces. Seed BOTH spellings an author could have written:
  // the FULLY-QUALIFIED dead name, and its bare local name.
  //
  // The bare half is not redundant. Where the survivor carries a DIFFERENT
  // local name — a `translate` folding `Sink.O3` onto `Chem.ozone` — nothing in
  // the flattened system is spelled `O3` any more, so the bare reference the
  // author wrote inside `Sink` resolves to nothing without it. Where the two
  // locals agree, the loop above already bound the bare name to the survivor
  // and `bind` leaves it alone: a LIVE variable always wins over a dead alias,
  // which is the precedence every other name-keyed surface uses — resolution
  // may never shadow a variable the system really has (CONFORMANCE_SPEC §5.35).
  for (const [gone, survivor] of Object.entries(flat.metadata.mergedVariableRenames)) {
    bind(gone, survivor)
    // The local name of an instance stands for all of them.
    if (!instances.has(survivor)) bind(gone.slice(gone.lastIndexOf('.') + 1), survivor)
  }

  const { placeholderInstances } = flat.metadata
  const allNames = [
    // An intermediate without an instance stays in scope, to be refused by name.
    ...Object.keys(placeholderInstances).filter((n) => placeholderInstances[n]!.length === 0),
    ...Object.keys(flat.stateVariables),
    ...Object.keys(flat.parameters),
    ...Object.keys(flat.observedVariables),
  ]
  function collect(component: Model | ReactionSystem, owner: string): void {
    const scope = { ...varToNamespaced }
    const prefix = owner + '.'
    if (component.discrete_events?.length || component.continuous_events?.length) {
      for (const [gone, survivor] of Object.entries(flat.metadata.mergedVariableRenames)) {
        if (gone.startsWith(prefix)) scope[gone.slice(prefix.length)] = survivor
      }
      for (const name of allNames) {
        if (name.startsWith(prefix)) scope[name.slice(prefix.length)] = name
      }
    }
    for (const event of [
      ...(component.discrete_events ?? []),
      ...(component.continuous_events ?? []),
    ]) {
      checkEvent(event, owner, scope)
    }
    for (const event of component.discrete_events ?? []) {
      flat.discreteEvents.push({
        ...event,
        trigger: namespaceEventTrigger(event.trigger, scope),
        affects: namespaceEventAffects(event.affects, scope),
      })
    }
    for (const event of component.continuous_events ?? []) {
      const next: ContinuousEvent = {
        ...event,
        conditions: event.conditions.map((c) => namespaceEventExpr(c, scope)) as [
          Expression,
          ...Expression[],
        ],
        affects: namespaceEventAffects(event.affects, scope),
      }
      if (event.affect_neg !== undefined && event.affect_neg !== null) {
        next.affect_neg = namespaceEventAffects(event.affect_neg, scope)
      }
      flat.continuousEvents.push(next)
    }
    for (const [key, child] of Object.entries(component.subsystems ?? {})) {
      if (!isSubsystemRef(child)) collect(child as Model | ReactionSystem, prefix + key)
    }
  }
  for (const table of [file.models, file.reaction_systems]) {
    for (const [name, component] of Object.entries(table ?? {})) {
      if (!isSubsystemRef(component)) collect(component as Model | ReactionSystem, name)
    }
  }
}

/**
 * Derive independent variables from the equation set: time is always present,
 * and a spatial axis is added when an UNDISCRETIZED spatial differential still
 * names it.
 */
function deriveIndependentVars(flat: FlattenedSystem): void {
  const dims = new Set<string>()
  for (const eq of flat.equations) {
    spatialDimsInExpr(eq.lhs, dims)
    spatialDimsInExpr(eq.rhs, dims)
  }
  // Document order, NOT sorted: a JS Set preserves insertion order, so spreading
  // it yields the order the scan first encountered each axis. Sorting here made
  // `full_coupled` (which names lon, lat, lev) emit lat, lev, lon. For a PDE the
  // axis order is the order a downstream array layout follows — see
  // esm-libraries-spec §4.7.5 step 4's ordering rule and §4.7.6.
  flat.independentVariables = ['t', ...dims]
}

// ---------------------------------------------------------------------------
// The §6.3.1 subsets, the `ic` classification, and the derived system kind
// ---------------------------------------------------------------------------

/**
 * A model-shaped view of the FLATTENED system that `classification` accepts.
 *
 * Classification is re-run over the flattened system rather than per component
 * because flattening moves the ground under it: `operator_compose` merges two
 * RHSs into one equation, `variable_map` deletes a parameter and promotes a
 * variable in its place, and the pointwise lift rewrites a scalar state ODE into
 * a `faq`. A per-component answer namespaced after the fact would describe
 * the document, not the system produced from it.
 *
 * The view hands the classifier the two DECLARED types plus the raw `update` /
 * `distribution` metadata and lets it derive everything else — the same code
 * path, and therefore the same answers, as the per-model accessors. Reading
 * {@link FlattenedVariable.type} (already a derived role) to answer a derived
 * question is precisely what 1.0.0 removes.
 */
function classificationView(flat: FlattenedSystem): Model {
  const variables: Record<string, ModelVariable> = {}
  const put = (name: string, v: FlattenedVariable, declared: 'unknown' | 'parameter'): void => {
    if (Object.prototype.hasOwnProperty.call(variables, name)) return
    const out: ModelVariable = { type: declared }
    if (v.units !== undefined) out.units = v.units
    if (v.default !== undefined) out.default = v.default
    if (v.shape !== undefined) out.shape = v.shape
    if (v.update !== undefined) out.update = v.update
    if (v.distribution !== undefined) out.distribution = v.distribution
    variables[name] = out
  }
  for (const [name, v] of Object.entries(flat.stateVariables)) put(name, v, 'unknown')
  for (const [name, v] of Object.entries(flat.observedVariables)) put(name, v, 'unknown')
  for (const [name, v] of Object.entries(flat.parameters)) put(name, v, 'parameter')
  return {
    variables,
    equations: flat.equations.map((eq) => ({ lhs: eq.lhs, rhs: eq.rhs })),
  } as Model
}

/**
 * Select `names` out of `maps`, keeping each map's insertion order.
 *
 * The classification accessors return SORTED name lists — a set-valued answer
 * spelled as a list. Step 4 requires DOCUMENT order of every map, so membership
 * comes from the accessor and POSITION comes from the already-document-ordered
 * map being filtered. Sorting here instead would be observable: a parameter
 * vector is positional.
 */
function inDocumentOrder(
  names: ReadonlySet<string>,
  ...maps: FlattenedVariableMap[]
): FlattenedVariableMap {
  const out: FlattenedVariableMap = {}
  for (const map of maps) {
    for (const [name, v] of Object.entries(map)) {
      if (names.has(name) && !Object.prototype.hasOwnProperty.call(out, name)) out[name] = v
    }
  }
  return out
}

/**
 * Fill the §6.3.1 SUBSET maps and the derived {@link FlattenedSystem.systemKind}.
 * Every membership decision is delegated to `classification`, the binding's only
 * sanctioned answer to these questions; nothing here re-implements an
 * `update.kind === 'wiener'` test.
 */
function classifyFlattened(flat: FlattenedSystem): void {
  const view = classificationView(flat)
  flat.algebraicVariables = inDocumentOrder(
    new Set(algebraicUnknowns(view)),
    flat.stateVariables,
    flat.observedVariables,
  )
  flat.brownianParameters = inDocumentOrder(new Set(classifyBrownian(view)), flat.parameters)
  flat.discreteParameters = inDocumentOrder(new Set(classifyDiscrete(view)), flat.parameters)
  flat.systemKind = classifySystemKind(view)
}

/**
 * Classify the initialization equations (esm-spec §11.4.3: every equation that
 * mentions `ic`) out of `equations`: each explicit initial condition into
 * `fieldIcs` as an ordered `(state, expr)` pair, every other one into
 * `initializationEquations`.
 *
 * An explicit initial condition pins a state's value at t=0 rather than
 * defining its dynamics, so a consumer folds it into `u0` instead of the RHS;
 * the others are the equations of the initialization system. Leaving either in
 * `equations` would make that list unusable for building a right-hand side
 * without filtering, and equation counts incomparable across bindings.
 *
 * Runs LAST — after the pointwise lift and the independent-variable derivation —
 * so every intermediate pass still sees the equation list it always did and only
 * the FINAL, observable `equations` differs.
 */
function collectFieldIcs(flat: FlattenedSystem, extents: ReadonlyMap<string, number>): void {
  const ics: FieldInitialCondition[] = []
  const system: FlattenedEquation[] = []
  const remaining: FlattenedEquation[] = []
  for (const eq of flat.equations) {
    if (!isInitializationEquation(eq)) {
      remaining.push(eq)
      continue
    }
    const explicit = explicitInitialCondition(eq.lhs, eq.rhs)
    if (explicit !== null) {
      const { target, value } = explicit
      // The value is the side that is not `ic(x)`.
      const side = value === eq.rhs ? 'rhs' : 'lhs'
      const ic = { state: target, expr: placeInitialValue(flat, extents, target, value) }
      ics.push(markBareApplication(ic, 'expr', bareApplication(eq, side)))
    } else {
      system.push(placeSolvedForm(flat, extents, eq))
    }
  }
  // Two that set the same cell of one state (esm-spec §11.4.3) -- an authored
  // `ic(x)` and an operator's `ic(_var)` expanded onto `x`, or two such
  // templates -- leave nothing to say which one holds, so the document is
  // refused rather than one silently winning. Two over separate cells are not a
  // conflict.
  const seen = new Map<string, InitialCoverage>()
  const duplicated = new Set<string>()
  for (const { state, expr } of ics) {
    if (duplicated.has(state)) continue
    const coverage = seen.get(state) ?? new InitialCoverage()
    if (coverage.add(expr)) duplicated.add(state)
    seen.set(state, coverage)
  }
  if (duplicated.size > 0) {
    throw new ConflictingDerivativeError(
      'states have more than one initial condition `ic(x)` setting the same cell ' +
        "(an authored one and an operator's `ic(_var)` expanded onto it, " +
        `or two such templates): ${[...duplicated].join(', ')}`,
    )
  }
  flat.fieldIcs = ics
  flat.initializationEquations = system
  flat.equations = remaining
}

/**
 * The value of an initial condition of `name` with its aggregations in
 * `name`'s frame (esm-spec §11.4.3, §4.3.4 rule 1): on the axes their index
 * sets name, and repeated along the others and along singletons, as in an
 * equation's right-hand side. An array written out in place that is shorter than
 * `name` becomes an aggregation over the cells it sets.
 */
function placeInitialValue(
  flat: FlattenedSystem,
  extents: ReadonlyMap<string, number>,
  name: string,
  value: Expression,
): Expression {
  const shape = (flat.stateVariables[name] ?? flat.observedVariables[name])?.shape
  if (!Array.isArray(shape) || shape.length === 0) return value
  return placeForUnknown(cellsSet(value, shape, extents), name, shape)
}

/**
 * {@link placeInFrame} for a value of the unknown `name` over `shape`, refusing
 * an index set it lacks with `array_shape_mismatch`.
 */
function placeForUnknown(value: Expression, name: string, shape: readonly string[]): Expression {
  return refusingForeignSets(name, shape, () => placeInFrame(value, shape))
}

/** `place()`, its {@link ForeignSetError} as the refusal for `name` over `shape`. */
function refusingForeignSets<T>(name: string, shape: readonly string[], place: () => T): T {
  try {
    return place()
  } catch (e) {
    if (!(e instanceof ForeignSetError)) throw e
    throw new FlattenError(
      `An equation giving '${name}' its values holds an aggregation over [${e.sets.join(', ')}], and ` +
        `'${name}', over [${shape.join(', ')}], has no index set '${e.foreign}' ` +
        `(esm-spec §4.3.4)`,
      ERROR_CODES.ARRAY_SHAPE_MISMATCH,
      { variable: name, result_shape: [...shape], missing_index_set: e.foreign },
    )
  }
}

/**
 * An equation of the initialization system, the other side of a solved form
 * (`ic(u) ~ e`, `e` reading starting values) in `u`'s frame too.
 */
function placeSolvedForm(
  flat: FlattenedSystem,
  extents: ReadonlyMap<string, number>,
  eq: FlattenedEquation,
): FlattenedEquation {
  const left = icTarget(eq.lhs)
  if (left !== null) {
    return carryTemplateOrigin(eq, { ...eq, rhs: placeInitialValue(flat, extents, left, eq.rhs) })
  }
  const right = icTarget(eq.rhs)
  if (right !== null) {
    return carryTemplateOrigin(eq, { ...eq, lhs: placeInitialValue(flat, extents, right, eq.lhs) })
  }
  return eq
}

// ---------------------------------------------------------------------------
// Pointwise spatial lift (esm-spec §10.5)
// ---------------------------------------------------------------------------
//
// Reaction ODE-gen and coupling both run at the AST level and IN THAT ORDER
// (reactions -> generic `D(sp) = Σ terms`; then `operator_compose` merges each
// species' reaction ODE with the spatial operator's advection makearray). What
// operator_compose does NOT do is array-ify the result: the merged
// `D(sp) = <reaction> + <-u·makearray(D(sp, wrt: x))>` still has a SCALAR `sp` while
// its advection makearray indexes `sp` per grid cell. The same holds for every
// other route a grid reaches a 0-D system by (a `variable_map` feeding a shaped
// field into a rate, an operator written elementwise, a partial translate).
// This pass performs the pointwise promotion — wrapping each lifted state ODE
// in an `faq` over the grid, reading each array operand and each operator
// makearray per cell, and recording the state's concrete grid shape.

function collectMakearrays(expr: Expression): ExpressionNode[] {
  const acc: ExpressionNode[] = []
  walkNodes(expr, (node) => {
    if (node.op === 'makearray') acc.push(node)
  })
  return acc
}

/** First bare-name leaf of an index-position expression (its loop variable). */
function indexArgLoop(expr: Expression): string | undefined {
  if (typeof expr === 'string') return expr
  if (!isNode(expr)) return undefined
  for (const arg of expr.args ?? []) {
    const v = indexArgLoop(arg)
    if (v !== undefined) return v
  }
  return undefined
}

/**
 * Ordered spatial loop variables of a lowered operator makearray, read from an
 * `index(<lifted species>, a1, …, aRank)` gather whose every position carries a
 * loop variable (the interior stencil).
 */
function detectLiftLoops(
  ma: ExpressionNode,
  lifted: ReadonlySet<string>,
  rank: number,
): string[] | undefined {
  let found: string[] | undefined
  walkNodes(ma, (node) => {
    if (found !== undefined) return
    if (node.op !== 'index' || node.args === undefined || node.args.length - 1 !== rank) return
    const head = node.args[0]
    if (typeof head !== 'string' || !lifted.has(head)) return
    const loops: string[] = []
    for (let k = 1; k < node.args.length; k++) {
      const lv = indexArgLoop(node.args[k])
      if (lv === undefined) return
      loops.push(lv)
    }
    found = loops
  })
  return found
}

/**
 * Per-dimension extent of a `makearray` (esm-spec §4.3.2): `1 … max stop` on
 * each axis, over the non-empty regions only. A region with an empty pair
 * `[start, start - 1]` on any axis covers no cell and does not count.
 */
function makearrayExtents(ma: ExpressionNode): number[] {
  const regions = ((ma as { regions?: unknown }).regions ?? []) as number[][][]
  if (regions.length === 0) return []
  const rank = regions[0].length
  const ext = new Array<number>(rank).fill(0)
  for (const region of regions) {
    if (region.length !== rank || isEmptyRegion(region)) continue
    for (let d = 0; d < rank; d++) ext[d] = Math.max(ext[d], Math.trunc(region[d][1]))
  }
  return ext
}

/** True iff a `makearray` region covers no cell: some pair is `[start, start - 1]`. */
function isEmptyRegion(region: readonly (readonly unknown[])[]): boolean {
  return region.some(([lo, hi]) => typeof lo === 'number' && typeof hi === 'number' && hi < lo)
}

/** The declared `size` of an index-set registry entry, if it has one. */
function indexSetSize(entry: unknown): number | undefined {
  const size = (entry as { size?: unknown } | null | undefined)?.size
  return typeof size === 'number' && Number.isInteger(size) ? size : undefined
}

/**
 * The index set each lift dimension is NAMED by, or `undefined` per dimension.
 *
 * Every operand an operator makearray gathers at the lift's own loops names an
 * index set at each position it declares a shape for: `index(u, i, j)` with `u`
 * on `[x, y]` says loop `i` runs over `x`. A name counts only when the registry
 * declares it with the dimension's extent as its size, which rejects a
 * staggered face array (`[x_nodes, y]`, one longer) gathered at the same loops.
 * A dimension with no such name, or with two different ones, is `undefined`. A
 * loop symbol repeated across dimensions (a diagonal gather) names nothing.
 * esm-libraries-spec §4.7.5, "Pointwise lift: index sets".
 */
function liftAxisNames(
  mas: ExpressionNode[],
  loops: string[],
  extents: number[],
  varShapes: ReadonlyMap<string, string[]>,
  indexSets: Record<string, unknown>,
): (string | undefined)[] {
  const evidence = loops.map(() => new Set<string>())
  const dimOf = new Map<string, number | undefined>()
  loops.forEach((l, d) => dimOf.set(l, dimOf.has(l) ? undefined : d))
  for (const ma of mas) {
    walkNodes(ma, (node) => {
      if (node.op !== 'index' || node.args === undefined) return
      const head = node.args[0]
      if (typeof head !== 'string') return
      const shape = varShapes.get(head)
      if (shape === undefined || shape.length !== node.args.length - 1) return
      shape.forEach((axis, p) => {
        const loop = indexArgLoop(node.args![p + 1])
        const d = loop === undefined ? undefined : dimOf.get(loop)
        if (d === undefined) return
        if (
          Object.prototype.hasOwnProperty.call(indexSets, axis) &&
          indexSetSize(indexSets[axis]) === extents[d]
        ) {
          evidence[d].add(axis)
        }
      })
    })
  }
  return evidence.map((names) => (names.size === 1 ? [...names][0] : undefined))
}

/**
 * The index set of every lift dimension (esm-libraries-spec §4.7.5, "Pointwise
 * lift: index sets"), registering a synthetic one where needed.
 *
 * Dimension `d` (1-based in the name) is, in order: the index set its gathered
 * operands name ({@link liftAxisNames}); else the only index set the document
 * declares (`declared`, grouped by size in `declaredBySize`) whose `size` is the
 * extent; else `_liftdim<d>_<extent>`, added to `indexSets` as an interval of
 * that size if it is not there yet.
 */
function liftIndexSets(
  mas: ExpressionNode[],
  loops: string[],
  extents: number[],
  varShapes: ReadonlyMap<string, string[]>,
  declared: Record<string, unknown>,
  declaredBySize: ReadonlyMap<number, string[]>,
  indexSets: Record<string, unknown>,
  species: string,
): string[] {
  const named = liftAxisNames(mas, loops, extents, varShapes, declared)
  return extents.map((extent, d) => {
    const name = named[d]
    if (name !== undefined) return name
    const candidates = declaredBySize.get(extent) ?? []
    if (candidates.length === 1) return candidates[0]
    const synthetic = `_liftdim${d + 1}_${extent}`
    if (!Object.prototype.hasOwnProperty.call(indexSets, synthetic)) {
      indexSets[synthetic] = { kind: 'interval', size: extent }
    } else if (indexSetSize(indexSets[synthetic]) !== extent) {
      throw new DimensionPromotionError(
        `pointwise lift: species '${species}' needs the index set '${synthetic}' of size ` +
          `${extent} for grid dimension ${d + 1}, but the document declares '${synthetic}' ` +
          `with a different size`,
      )
    }
    return synthetic
  })
}

/**
 * The ops that restructure a WHOLE array (esm-spec §4.3.5). Inside a lifted
 * right-hand side there is no per-cell reading of their operands, so an array
 * operand beneath one is refused rather than gathered per cell.
 */
const LIFT_WHOLE_ARRAY_OPS: ReadonlySet<string> = new Set(['reshape', 'transpose', 'concat'])

/**
 * The grid a lifted equation is rewritten over: its loop variables, the index
 * set each loop runs over (positionally parallel to `loops`), and the species
 * being lifted (for diagnostics).
 */
interface LiftGrid {
  loops: readonly string[]
  axes: readonly string[]
  species: string
}

/**
 * Rewrite a scalar (merged reaction + operator) RHS into its per-cell form over
 * the lift grid. Each spatial-operator `makearray` becomes
 * `index(makearray, loops…)` (its region values already index per cell). An
 * array-valued `faq` over named index sets, written out or the value of a
 * definition, is read at the cell like a variable over them. Any other `faq` and
 * an `index` carry their own indexing and are left untouched, except in the
 * expansion of a definition (`applied`): there the body and filter of a
 * reduction and the subscripts of an `index` are read per cell too (esm-spec
 * §9.6.11).
 *
 * A bare reference to a lifted species becomes `index(species, loops…)`. A bare
 * reference to a variable with a declared shape is gathered per cell by
 * index-set NAME (esm-spec §4.3.4), never by position ({@link liftGatherShaped}):
 * each of its axes is read at the loop that runs over that index set, so a
 * `[lev]` profile in a `[lon, lat, lev]` lift is `index(p, k)` and a
 * `[lev, lat, lon]` field is `index(m, k, j, i)`.
 *
 * Where the variable sits decides what happens when it shares NO index set with
 * the grid. Under an elementwise operator it must be read per cell, so that is
 * an error. As an argument of any other op (an open-tier op, say, whose lookup
 * table is a shaped parameter) it is consumed whole under that op's contract and
 * stays bare. The whole-array shape ops (`reshape`, `transpose`, `concat`) have
 * no per-cell reading at all, so any array operand beneath one is an error.
 */
function liftRhsToCell(
  expr: Expression,
  arrayVars: ReadonlySet<string>,
  varShapes: ReadonlyMap<string, string[]>,
  grid: LiftGrid,
  elementwise: boolean,
  applied = false,
): Expression {
  if (typeof expr === 'string') {
    if (!arrayVars.has(expr)) return expr
    const shape = varShapes.get(expr)
    return shape === undefined
      ? { op: 'index', args: [expr, ...grid.loops] }
      : liftGatherShaped(expr, shape, grid, elementwise)
  }
  if (!isNode(expr)) return expr
  if (expr.op === 'makearray') {
    // Tag the makearray with its loop symbols so the evaluator binds each
    // region's own arange when materializing the field; otherwise a per-cell
    // gather would read the stencil out of bounds.
    const ma = { ...expr, output_idx: [...grid.loops] } as ExpressionNode
    return { op: 'index', args: [ma, ...grid.loops] }
  }
  const inside = applied || templateOrigin(expr) !== undefined
  const read = (e: Expression, names = arrayVars): Expression =>
    liftRhsToCell(e, names, varShapes, grid, true, inside)
  if (expr.op === 'faq') {
    const produced = elementwise ? producerAxes(expr) : undefined
    if (produced !== undefined) return liftGatherShaped(expr, produced, grid, elementwise)
    if (!inside || !isReduction(expr)) return expr
    const bound = boundBy(expr, new Set())
    const free = new Set([...arrayVars].filter((name) => !bound.has(name)))
    const { expr: body, filter } = expr as { expr?: Expression; filter?: Expression }
    return {
      ...expr,
      ...(body === undefined ? {} : { expr: read(body, free) }),
      ...(filter === undefined ? {} : { filter: read(filter, free) }),
    } as ExpressionNode
  }
  if (expr.op === 'index') {
    if (!inside) return expr
    const [base, ...subscripts] = (expr.args ?? []) as Expression[]
    return { ...expr, args: [base, ...subscripts.map((a) => read(a))] } as ExpressionNode
  }
  if (LIFT_WHOLE_ARRAY_OPS.has(expr.op)) {
    const name = firstArrayOperand(expr, arrayVars)
    if (name !== undefined) {
      throw new DimensionPromotionError(
        `pointwise lift: '${name}' is an operand of '${expr.op}' in the right-hand side ` +
          `of species '${grid.species}'; '${expr.op}' consumes a whole array, so it has no ` +
          `per-cell reading on the lifted grid`,
      )
    }
    return expr
  }
  const inner = isElementwiseNode(expr)
  return {
    ...expr,
    args: (expr.args ?? []).map((a) => liftRhsToCell(a, arrayVars, varShapes, grid, inner, inside)),
  } as ExpressionNode
}

/** The first bare variable reference in `expr` (through `args`) that names an array operand. */
function firstArrayOperand(expr: Expression, arrayVars: ReadonlySet<string>): string | undefined {
  if (typeof expr === 'string') return arrayVars.has(expr) ? expr : undefined
  if (!isNode(expr)) return undefined
  for (const a of expr.args ?? []) {
    const found = firstArrayOperand(a, arrayVars)
    if (found !== undefined) return found
  }
  return undefined
}

/**
 * Gather the array `name`, a shaped variable or a `faq`, at the current cell of
 * the lift grid, by index-set name (esm-spec §4.3.4).
 *
 * Each declared axis is read at the loop whose index set it names, so a SUBSET
 * of the grid's index sets replicates along the others and a permuted shape
 * transposes. A shape identical to the grid's is the positional gather.
 *
 * Refused, because no per-cell read would be right:
 * - an axis the grid is not shaped over, alongside axes it is (a staggered
 *   `[lon, lat, lev_edge]` field), or in elementwise position at all;
 * - a shape that repeats an index set, or a grid that does, where the
 *   variable's shape is not the grid's own: there is then no single loop for
 *   the repeated name.
 *
 * A variable sharing no index set with the grid, outside elementwise position,
 * stays bare: it is a whole-array argument of the enclosing op.
 */
function liftGatherShaped(
  name: Expression,
  shape: readonly string[],
  grid: LiftGrid,
  elementwise: boolean,
): Expression {
  if (shape.length === grid.axes.length && shape.every((a, d) => a === grid.axes[d])) {
    return { op: 'index', args: [name, ...grid.loops] }
  }
  const foreign = shape.filter((a) => !grid.axes.includes(a))
  if (foreign.length === shape.length && !elementwise) return name
  const mismatch = (why: string): DimensionPromotionError =>
    new DimensionPromotionError(
      `pointwise lift: '${typeof name === 'string' ? name : 'a faq'}' (shape ${JSON.stringify(shape)}) cannot be read per cell ` +
        `on the grid ${JSON.stringify(grid.axes)} that species '${grid.species}' is lifted ` +
        `to: ${why} (esm-spec §4.3.4)`,
    )
  if (foreign.length > 0) {
    throw mismatch(`the grid is not shaped over index set '${foreign[0]}'`)
  }
  const args: Expression[] = [name]
  shape.forEach((axis, d) => {
    if (shape.slice(0, d).includes(axis)) {
      throw mismatch(`index set '${axis}' appears twice in its shape`)
    }
    const p = grid.axes.indexOf(axis)
    if (grid.axes.lastIndexOf(axis) !== p) {
      throw mismatch(`the grid runs over index set '${axis}' on more than one axis`)
    }
    args.push(grid.loops[p])
  })
  return { op: 'index', args }
}

/** The state a `D(x, t)` left-hand side differentiates, else `undefined`. */
function liftDTarget(lhs: Expression): string | undefined {
  if (isNode(lhs) && lhs.op === 'D' && lhs.args !== undefined && typeof lhs.args[0] === 'string') {
    return lhs.args[0]
  }
  return undefined
}

/** The top-level component a flattened name belongs to: its first segment. */
function topComponent(name: string): string {
  const dot = name.indexOf('.')
  return dot < 0 ? name : name.slice(0, dot)
}

/**
 * A value-axes result: the ordered index sets an expression's value spans
 * (empty: a scalar), or `undefined` when the lift's shape inference cannot
 * decide.
 */
type LiftAxes = string[] | undefined

/**
 * The lift's shape inference (esm-libraries-spec §4.7.5, "Pointwise lift: which
 * states are lifted"): the index sets an expression's value spans, under
 * esm-spec §4.3.4.
 *
 * Memoized over definitions, so the answer does not depend on the order the
 * equations are visited in; a definition cycle is undecided. `masked` names
 * read as scalars: the sources of the non-pointwise `variable_map` edges into
 * the component being decided.
 */
class LiftShapes {
  private readonly memo = new Map<string, LiftAxes>()

  constructor(
    private readonly variables: ReadonlyMap<string, FlattenedVariable>,
    private readonly defs: ReadonlyMap<string, Expression>,
    private readonly lifted: ReadonlyMap<string, string[]>,
    private readonly masked: ReadonlySet<string> = new Set(),
  ) {}

  nameAxes(name: string): LiftAxes {
    if (name === 't' || this.masked.has(name)) return []
    const lifted = this.lifted.get(name)
    if (lifted !== undefined) return [...lifted]
    if (this.memo.has(name)) return this.memo.get(name)
    const v = this.variables.get(name)
    if (v === undefined) return undefined
    if (v.shape !== undefined) return [...v.shape]
    const body = this.defs.get(name)
    if (body === undefined) return []
    this.memo.set(name, undefined)
    const out = this.exprAxes(body)
    this.memo.set(name, out)
    return out
  }

  exprAxes(expr: Expression): LiftAxes {
    if (typeof expr === 'string') return this.nameAxes(expr)
    if (numericValue(expr) !== undefined || typeof expr === 'boolean') return []
    if (!isNode(expr)) return undefined
    const args = (expr.args ?? []) as Expression[]
    if (expr.op === 'index') {
      for (const sub of args.slice(1)) {
        const axes = this.exprAxes(sub)
        if (axes === undefined || axes.length > 0) return undefined
      }
      return []
    }
    if (expr.op === 'faq') {
      const outputIdx = (expr as { output_idx?: unknown }).output_idx
      if (!Array.isArray(outputIdx) || outputIdx.length === 0) return []
      const ranges = ((expr as { ranges?: unknown }).ranges ?? {}) as Record<string, unknown>
      const axes: string[] = []
      for (const sym of outputIdx) {
        const spec = typeof sym === 'string' ? ranges[sym] : undefined
        const from = (spec as { from?: unknown } | null | undefined)?.from
        if (typeof spec !== 'object' || spec === null || typeof from !== 'string') return undefined
        axes.push(from)
      }
      return axes
    }
    if (expr.op === 'D') {
      const wrt = (expr as { wrt?: unknown }).wrt
      if ((wrt === undefined || wrt === null || wrt === 't') && args.length === 1) {
        return this.exprAxes(args[0])
      }
    }
    if (!isElementwiseNode(expr)) return undefined
    const out: string[] = []
    for (const a of args) {
      const axes = this.exprAxes(a)
      if (axes === undefined) return undefined
      for (const x of axes) if (!out.includes(x)) out.push(x)
    }
    return out
  }
}

/**
 * How one lifted state's equation is rewritten: the index set of each grid
 * dimension, their sizes, and, for a state reached by an operator `makearray`,
 * the loop symbols read off it (`undefined`: fresh loops).
 */
interface LiftPlan {
  axes: string[]
  extents: number[]
  loops?: string[]
}

/**
 * Pointwise spatial lift (esm-spec §10.5; esm-libraries-spec §4.7.5, "Pointwise
 * lift: which states are lifted").
 *
 * A scalar state is a lift candidate when its merged equation carries an
 * operator `makearray` (the operator route) or its right-hand side is an array
 * under the lift's shape inference ({@link LiftShapes}). A candidate lifts its
 * whole top-level component: every scalar state of that model or reaction
 * system goes onto the same grid. Lifting can make further right-hand sides
 * arrays, so the search repeats until no new component is lifted. Each lifted
 * equation is rewritten into a `faq` over the grid, its array operands read per
 * cell.
 *
 * A component two candidates put on different grids is refused with
 * {@link DimensionPromotionError}. Coupling entries with an explicit `lifting`
 * other than `"pointwise"` do not trigger the lift: an `operator_compose` one
 * takes its components out of the operator route, and a `variable_map` one
 * reads its source as a scalar when deciding the target's component.
 *
 * @internal Exported only so the unit tests can drive the lift directly; not
 * part of the package's public API (`index.ts` does not re-export it).
 */
export function applyPointwiseLift(flat: FlattenedSystem, coupling: CouplingEntry[]): void {
  const noOperatorRoute = new Set<string>()
  const masks = new Map<string, Set<string>>()
  for (const c of coupling) {
    const e = c as unknown as Record<string, unknown>
    const lifting = e.lifting
    if (lifting === undefined || lifting === null || lifting === 'pointwise') continue
    if (c.type === 'operator_compose') {
      for (const s of (e.systems as string[] | undefined) ?? [])
        noOperatorRoute.add(topComponent(s))
    } else if (
      c.type === 'variable_map' &&
      typeof e.to === 'string' &&
      typeof e.from === 'string'
    ) {
      if (e.to === '' || e.from === '') continue
      const comp = topComponent(e.to)
      const set = masks.get(comp)
      if (set === undefined) masks.set(comp, new Set([e.from]))
      else set.add(e.from)
    }
  }

  const isLiftState = (name: string): boolean => {
    const v = flat.stateVariables[name]
    return v !== undefined && (v.shape === undefined || v.shape.length === 0)
  }

  const defs = new Map<string, Expression>()
  for (const eq of flat.equations) {
    if (typeof eq.lhs === 'string' && !defs.has(eq.lhs)) defs.set(eq.lhs, eq.rhs)
  }
  const states = Object.keys(flat.stateVariables).filter(
    (n) => !defs.has(n) && !(n in flat.observedVariables) && isLiftState(n),
  )
  const variables = new Map<string, FlattenedVariable>()
  for (const table of [flat.parameters, flat.observedVariables, flat.stateVariables]) {
    for (const [name, v] of Object.entries(table)) variables.set(name, v)
  }
  const tendencies: [string, FlattenedEquation][] = []
  for (const eq of flat.equations) {
    const t = liftDTarget(eq.lhs)
    if (t !== undefined && isLiftState(t)) tendencies.push([t, eq])
  }

  // Every declared shape: it names the operator route's index sets
  // (liftAxisNames) and gathers an operand per cell by index-set name.
  const varShapes = new Map<string, string[]>()
  for (const table of [flat.parameters, flat.observedVariables, flat.stateVariables]) {
    for (const [name, v] of Object.entries(table)) {
      if (v.shape !== undefined && v.shape.length > 0 && !varShapes.has(name)) {
        varShapes.set(name, [...v.shape])
      }
    }
  }
  // The registry as the document declares it, before the lift adds any
  // `_liftdim<d>_<extent>` set: only a declared set is matched by size.
  const declared = { ...flat.indexSets }
  const declaredBySize = new Map<number, string[]>()
  for (const [name, entry] of Object.entries(declared)) {
    const size = indexSetSize(entry)
    if (size === undefined) continue
    const names = declaredBySize.get(size)
    if (names === undefined) declaredBySize.set(size, [name])
    else names.push(name)
  }

  // The operator route: a scalar state whose merged equation carries an
  // operator makearray. Its grid is read off the makearray.
  const operatorRoute = new Set<string>()
  for (const [t, eq] of tendencies) {
    if (!noOperatorRoute.has(topComponent(t)) && collectMakearrays(eq.rhs).length > 0) {
      operatorRoute.add(t)
    }
  }
  const plans = new Map<string, LiftPlan>()
  for (const [target, eq] of tendencies) {
    if (!operatorRoute.has(target) || plans.has(target)) continue
    const mas = collectMakearrays(eq.rhs)
    const regions = ((mas[0] as { regions?: number[][][] }).regions ?? []) as number[][][]
    if (regions.length === 0) continue
    const rank = regions[0].length
    let loops: string[] | undefined
    for (const ma of mas) {
      loops = detectLiftLoops(ma, operatorRoute, rank)
      if (loops !== undefined) break
    }
    if (loops === undefined) {
      throw new DimensionPromotionError(
        `pointwise lift: could not determine the spatial loop variables for species ` +
          `'${target}' from its operator makearray`,
      )
    }
    const extents = makearrayExtents(mas[0])
    const axes = liftIndexSets(
      mas,
      loops,
      extents,
      varShapes,
      declared,
      declaredBySize,
      flat.indexSets,
      target,
    )
    plans.set(target, { axes, extents: [...extents], loops: [...loops] })
  }

  const sizeOf = (axis: string, state: string): number => {
    const size = indexSetSize(flat.indexSets[axis])
    if (size === undefined) {
      throw new DimensionPromotionError(
        `pointwise lift: state '${state}' would be lifted onto index set ` +
          `'${axis}', which has no declared size`,
      )
    }
    return size
  }

  const twoGrids = (
    comp: string,
    first: string,
    grid: string[],
    other: string,
    axes: string[],
  ): void => {
    const gridSet = new Set(grid)
    const axesSet = new Set(axes)
    if (axesSet.size === gridSet.size && [...axesSet].every((a) => gridSet.has(a))) return
    throw new DimensionPromotionError(
      `pointwise lift: component '${comp}' would be lifted onto two grids: ` +
        `state '${first}' onto ${JSON.stringify(grid)} and state '${other}' onto ` +
        `${JSON.stringify(axes)}`,
    )
  }

  // Operator-route plans, as opposed to the component grid a later pass gives.
  const operatorPlans = new Set(plans.keys())
  const liftedAxes = new Map<string, string[]>()
  const liftedComponents = new Set<string>()

  // Every candidate of every component `wanted` accepts, each read with the
  // component's own states scalar and every other lifted state at its lift
  // index sets.
  const candidatesOf = (wanted: (comp: string) => boolean): Map<string, [string, string[]][]> => {
    const inference = new Map<string, LiftShapes>()
    const found = new Map<string, [string, string[]][]>()
    const record = (comp: string, target: string, axes: string[]): void => {
      const list = found.get(comp)
      if (list === undefined) found.set(comp, [[target, axes]])
      else list.push([target, axes])
    }
    for (const [target, eq] of tendencies) {
      const comp = topComponent(target)
      if (!wanted(comp)) continue
      if (operatorPlans.has(target)) {
        record(comp, target, plans.get(target)!.axes)
        continue
      }
      let shapes = inference.get(comp)
      if (shapes === undefined) {
        const others = new Map<string, string[]>()
        for (const [s, a] of liftedAxes) if (topComponent(s) !== comp) others.set(s, a)
        shapes = new LiftShapes(variables, defs, others, masks.get(comp) ?? new Set())
        inference.set(comp, shapes)
      }
      const axes = shapes.exprAxes(eq.rhs)
      if (axes !== undefined && axes.length > 0) record(comp, target, axes)
    }
    return found
  }

  // Whole-component lift, to a fixpoint.
  // The candidate that gave each lifted component its grid.
  const grids = new Map<string, [string, string[]]>()
  for (;;) {
    const found = candidatesOf((comp) => !liftedComponents.has(comp))
    if (found.size === 0) break
    for (const [comp, candidates] of found) {
      const [first, grid] = candidates[0]
      for (const [other, axes] of candidates.slice(1)) twoGrids(comp, first, grid, other, axes)
      if (new Set(grid).size !== grid.length) {
        throw new DimensionPromotionError(
          `pointwise lift: state '${first}' would be lifted onto ${JSON.stringify(grid)}, ` +
            `which names one index set twice`,
        )
      }
      for (const state of states) {
        if (topComponent(state) !== comp) continue
        let plan = plans.get(state)
        if (plan === undefined) {
          plan = { axes: [...grid], extents: grid.map((a) => sizeOf(a, state)) }
          plans.set(state, plan)
        }
        liftedAxes.set(state, plan.axes)
      }
      liftedComponents.add(comp)
      grids.set(comp, [first, grid])
    }
  }
  if (liftedAxes.size === 0) return

  // A state can become a candidate only after its component was lifted, when
  // a later pass lifts a component it reads. Search the lifted components'
  // candidates once more with every lift final, so the answer does not depend
  // on which pass lifted what.
  for (const [comp, candidates] of candidatesOf((comp) => liftedComponents.has(comp))) {
    const [first, grid] = grids.get(comp)!
    for (const [other, axes] of candidates) twoGrids(comp, first, grid, other, axes)
  }

  // The lifted states live on the lift's index sets: each `shape` names them
  // and `liftedShapes` records their sizes (esm-libraries-spec §4.7.5).
  for (const state of states) {
    if (!liftedAxes.has(state)) continue
    const plan = plans.get(state)!
    flat.liftedShapes[state] = [...plan.extents]
    flat.stateVariables[state] = { ...flat.stateVariables[state], shape: [...plan.axes] }
  }

  // Operands read per cell: every array on the lifted system — the lifted
  // states, every declared shape, and every unshaped observed whose definition
  // is an array under the lift's shape inference.
  const readShapes = new Map(varShapes)
  for (const [name, axes] of liftedAxes) readShapes.set(name, axes)
  const final = new LiftShapes(variables, defs, liftedAxes)
  for (const name of defs.keys()) {
    if (readShapes.has(name) || !variables.has(name)) continue
    const axes = final.nameAxes(name)
    if (axes !== undefined && axes.length > 0) readShapes.set(name, axes)
  }
  const arrayVars = new Set<string>(readShapes.keys())

  const next: FlattenedEquation[] = []
  for (const eq of flat.equations) {
    const target = liftDTarget(eq.lhs)
    if (target === undefined || !liftedAxes.has(target)) {
      next.push(eq)
      continue
    }
    const plan = plans.get(target)!
    const rank = plan.axes.length
    const loops = plan.loops ?? freshLoops([eq.lhs, eq.rhs], rank)
    const ranges: Record<string, { from: string }> = {}
    for (let d = 0; d < rank; d++) ranges[loops[d]] = { from: plan.axes[d] }

    // Per-cell indexing applies inside each contribution; the `faq` wrapper goes
    // around their sum (§4.7.5 provenance table).
    const grid: LiftGrid = { loops, axes: plan.axes, species: target }
    const contributions: Contribution[] = contributionsOf(eq).map((c) => ({
      expr: liftRhsToCell(c.expr, arrayVars, readShapes, grid, true),
      origins: c.origins,
    }))
    // `args: []` is not decoration: a `faq` carries its body in `expr`,
    // but the canonical node shape (and `isExprNode`) still requires the `args`
    // slot, and the Python oracle emits it the same way.
    next.push({
      lhs: {
        op: 'faq',
        args: [],
        output_idx: [...loops],
        ranges,
        expr: { op: 'D', args: [{ op: 'index', args: [target, ...loops] }], wrt: 't' },
      } as unknown as ExpressionNode,
      rhs: {
        op: 'faq',
        args: [],
        output_idx: [...loops],
        ranges,
        expr: foldContributions(contributions),
      } as unknown as ExpressionNode,
      sourceSystem: eq.sourceSystem,
      contributions,
      lifted: true,
    })
  }
  flat.equations = next
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

/**
 * Flatten a coupled multi-system ESM file into a single unified system
 * (esm-libraries-spec §4.7.5).
 *
 * The result is the canonical intermediate representation: dot-namespaced
 * variables carrying their full declared metadata, equations as Expression trees,
 * coupling rules resolved INTO the equation set, and the registries needed to
 * consume it without re-reading the source document.
 *
 * @throws {FlattenError} when the file has no models and no reaction systems,
 *   when a declaration name breaks esm-spec §4.9.1.3-§4.9.1.6 (a dotted or
 *   empty key, a dotted independent variable, or a model and a reaction system
 *   sharing a key), when the flattened system's equations do not balance its
 *   unknowns (`equation_count_mismatch`, §4.9.4),
 *   when a variable carries a type esm 1.0.0 removed, or when a component has
 *   an unresolved `{ref}` mount. Resolve mounts with `resolveSubsystemRefs` first.
 * @throws {ConflictingDerivativeError} when two source systems define
 *   non-additive equations for the same dependent variable.
 * @throws {CoupleAdditiveNoTendencyError} when a `couple` connector equation
 *   with `transform: "additive"` (or none) targets something with no `D(to)`
 *   tendency to add to (esm-spec §10.3).
 * @throws {CoupleMultiplicativeNoTendencyError} when a `couple` connector
 *   equation with `transform: "multiplicative"` targets something with no
 *   `D(to)` tendency to multiply (esm-spec §10.3).
 * @throws {CoupleReplacementNotAlgebraicError} when a `couple` connector
 *   equation with `transform: "replacement"` targets a parameter, an undeclared
 *   name, or an unknown with a `D(to)` tendency (esm-spec §10.3).
 * @throws {DomainUnitMismatchError} when an `identity` `variable_map` bridges two
 *   variables whose declared, non-empty units differ.
 */
export function flatten(file: EsmFile, options: FlattenOptions = {}): FlattenedSystem {
  const hasModels = Object.keys(file.models ?? {}).length > 0
  const hasReactions = Object.keys(file.reaction_systems ?? {}).length > 0
  if (!hasModels && !hasReactions) {
    throw new FlattenError('Cannot flatten an EsmFile with no models or reaction systems')
  }
  // esm-spec §4.9.1.3-§4.9.1.6: every name a scoped reference walks must be
  // usable — no dotted or empty key, no dotted independent variable, no key
  // shared by a model and a reaction system.
  const [keyFinding] = declarationKeyFindings(file)
  if (keyFinding !== undefined) {
    throw new FlattenError(
      `${keyFinding.path}: ${keyFinding.message}`,
      keyFinding.code,
      keyFinding.details,
    )
  }

  forEachComponent(
    file,
    ({ isReference, scopedName, component }) => {
      if (isReference) {
        throw new FlattenError(
          `Component '${scopedName}' has unresolved ref '${component.ref}'; call resolveSubsystemRefs before flattening`,
          ERROR_CODES.UNRESOLVED_SUBSYSTEM_REF,
          { component: scopedName, ref: component.ref },
        )
      }
    },
    { recurse: true },
  )

  // Expand `coupling_import` entries (esm-spec §10.10.3) into concrete edges
  // BEFORE any coupling processing. A file with no such entries yields its
  // `coupling` array verbatim and needs no options.
  const couplingEntries = (expandCouplingImports(file, options) ?? []).map((edge, i) =>
    expandTransformReferences(edge, file, `coupling[${i}].transform`),
  )

  // esm-spec §4.6, §6.3.2: every name a component's equations, update rules
  // and bounds read resolves.
  checkUndefinedReferences(file, couplingEntries)

  // esm-spec §8.5.1 "When rules 2 and 3 are checked": a record shape
  // validation could not see (an imported `param_to_var` edge) is judged
  // against the expanded sequence.
  checkRecordShapes(file, couplingEntries)

  // Preflight: reject an `identity` variable_map bridging different declared
  // units (§4.7.6). Runs over the expanded list so imported edges are checked.
  checkVariableMapUnits(file, couplingEntries)
  const conflicting = conflictingDerivativeSpecies(file, couplingEntries)
  if (conflicting.length > 0) {
    throw new ConflictingDerivativeError(
      'species with both an explicit derivative equation and a reaction contribution: ' +
        `${conflicting.join(', ')} (esm-libraries-spec §4.7.5)`,
    )
  }

  // 1. Collect every component into a per-system bag of variables + equations.
  const { components, sourceSystems } = collectComponents(file)
  const metadata: FlattenMetadata = {
    sourceSystems: [...sourceSystems],
    couplingRules: [],
    operatorApplies: [],
    callbacks: [],
    mergedVariableRenames: {},
    placeholderInstances: {},
  }

  // 2. Resolve coupling entries into the per-component equation sets.
  const intermediates = applyCouplings(file, components, metadata, couplingEntries)

  // 3. Assemble one system from the per-component pieces.
  const flat = assembleSystem(file, components, metadata)
  setLoaderRecordCounts(file, couplingEntries, flat.loaderFields)

  // 4. Collect and namespace events.
  namespaceEvents(file, flat, intermediates)

  // 4b. Pointwise spatial lift (esm-spec §10.5) over the expanded couplings.
  applyPointwiseLift(flat, couplingEntries)
  checkLiftedAxes(flat, intermediates.operators.scalarStates)

  // 4c. esm-libraries-spec §4.7.5 step 3a: resolve every right-hand-side
  //     structural `D` to the tendency the system defines (esm-spec §4.2). After
  //     the coupling rules and the lift, so a merged state yields its WHOLE
  //     tendency.
  resolveRhsTimeDerivatives(flat)

  // 5. Domain pass-through.
  if (file.domain !== undefined) flat.domain = file.domain as Domain

  // 6. Derive independent variables from the equation set.
  deriveIndependentVars(flat)

  // 7. The remaining canonical step-4 fields, all over the FINISHED system so
  //    they see the equations coupling and the lift actually produced.
  classifyFlattened(flat)
  const extents = indexSetExtents(flat)
  collectFieldIcs(flat, extents)
  checkFlattenedBalance(flat, extents)
  flat.templateRegistry = mergedTemplateRegistry(file)

  // 8. Bring a scaled ANGLE argument of `sin`/`cos`/`tan` to radians
  //    (esm-spec §4.8.3, issue #409). See `normalizeFlattenedAngleArguments`.
  normalizeFlattenedAngleArguments(flat)

  // 9. Write the elementwise lift (esm-spec §9.6.11) into the equations.
  liftElementwiseApplications(flat)

  return flat
}

/**
 * The flatten-time equation balance (esm-spec §4.9.4 layer 2, Q-134): the
 * composed system's equations against its unknowns, after every coupling entry
 * has been applied. Runs after {@link collectFieldIcs}, so `flat.equations`
 * holds no initialization equation.
 *
 * A reaction-system species that no equation targets (by a `D(X)` or a bare `X`
 * left-hand side) is not counted: it is the inert or catalyst case of
 * esm-libraries-spec §4.6.1, left unconstrained on purpose.
 *
 * An ARRAYED unknown — one with a `shape` (declared or given by the lift), or
 * one some equation writes element by element — counts as one unknown, and all
 * the equations that write it as one equation (Q-149). Its equations' regions
 * must then cover its index space exactly once, which {@link checkArrayCovers}
 * checks when every one of them is analysable.
 */
function checkFlattenedBalance(flat: FlattenedSystem, extents: ReadonlyMap<string, number>): void {
  const unknowns = new Map<string, FlattenedVariable>()
  for (const group of [flat.stateVariables, flat.observedVariables]) {
    for (const [name, v] of Object.entries(group)) unknowns.set(name, v)
  }
  const writers = new Map<string, number[]>()
  const writes = flat.equations.map((eq) => lhsWrite(eq.lhs, flat.indexSets))
  const arrayed = new Set<string>()
  for (const [name, v] of unknowns) {
    if (v.shape !== undefined && v.shape.length > 0) arrayed.add(name)
  }
  flat.equations.forEach((eq, i) => {
    const targets = new Set(Object.keys(countDerivatives(eq.lhs)))
    const target = writes[i]?.target
    if (target !== undefined) {
      targets.add(target)
      if (writesArrayPart(eq.lhs)) arrayed.add(target)
    }
    for (const name of targets) {
      const indices = writers.get(name)
      if (indices === undefined) writers.set(name, [i])
      else indices.push(i)
    }
  })
  // Every equation writing one arrayed variable counts once between them.
  const arrayedWritten = new Set<string>()
  let equationCount = 0
  writes.forEach((write) => {
    if (write === undefined || !arrayed.has(write.target)) equationCount++
    else if (!arrayedWritten.has(write.target)) {
      arrayedWritten.add(write.target)
      equationCount++
    }
  })
  const counted = [...unknowns.values()]
    .filter((v) => v.type !== 'species' || writers.has(v.name))
    .map((v) => v.name)
  if (counted.length !== equationCount) {
    const untargeted = counted.filter((name) => !writers.has(name)).sort()
    // A scalar unknown more than one equation targets — the doubly-defined
    // unknown of CONFORMANCE_SPEC §5.52, `D(x) ~ f` beside `x ~ g` — is the
    // cause the count is only the symptom of, so it is named with its
    // equations (esm-spec §4.9.4 item 2).
    const overtargeted: string[] = []
    let doubly = ''
    for (const name of [...counted].sort()) {
      if (arrayed.has(name)) continue
      const indices = writers.get(name)
      if (indices === undefined || indices.length < 2) continue
      const shown = indices.map((i) => {
        const eq = flat.equations[i]!
        return `\`${showMath(eq.lhs)} ~ ${showMath(eq.rhs)}\``
      })
      overtargeted.push(name)
      doubly += `; ${name} is targeted by ${shown.join(' and by ')}`
    }
    throw new FlattenError(
      `The flattened system has ${equationCount} equation(s) for ${counted.length} ` +
        `unknown(s) (esm-spec §4.9.4)` +
        (untargeted.length > 0 ? `; no equation targets ${untargeted.join(', ')}` : '') +
        doubly,
      ERROR_CODES.EQUATION_COUNT_MISMATCH,
      {
        unknowns: [...counted].sort(),
        equations: equationCount,
        ...(untargeted.length > 0 ? { missing_equations_for: untargeted } : {}),
        ...(overtargeted.length > 0 ? { overtargeted } : {}),
      },
    )
  }
  checkArrayCovers(flat, unknowns, arrayed, writes)
  checkShapeCovers(flat, unknowns, extents)
}

/** The extent of each index set of `flat` that has one. */
function indexSetExtents(flat: FlattenedSystem): Map<string, number> {
  const extents = new Map<string, number>()
  for (const [name, set] of Object.entries(flat.indexSets)) {
    const { members } = set as { members?: unknown }
    const size = intervalSize(set) ?? (Array.isArray(members) ? members.length : undefined)
    if (size !== undefined) extents.set(name, size)
  }
  return extents
}

/**
 * Refuse an `output_idx` that names a symbol twice (`repeated_output_index`,
 * esm-spec §4.3.1), and a definition, a `D(u)` right-hand side or an explicit
 * initial condition that does not fit the cells it gives values to
 * (`array_shape_mismatch`, §4.3.4, §6.3, §11.4.3).
 */
function checkShapeCovers(
  flat: FlattenedSystem,
  unknowns: ReadonlyMap<string, FlattenedVariable>,
  extents: ReadonlyMap<string, number>,
): void {
  const written: Array<[Expression, ValueFrame]> = []
  const shapeOf = (name: string) => unknowns.get(name)?.shape ?? []
  const initial = (name: string, value: Expression) =>
    written.push([value, declaredFrame(name, shapeOf(name), 'initial', extents)])
  const sides: Expression[] = []
  for (const { lhs, rhs } of flat.equations) {
    sides.push(lhs, rhs)
    const frame = equationFrame(lhs, rhs, shapeOf, extents)
    if (frame !== undefined) written.push([atLeftHandCell(lhs, rhs), frame])
  }
  for (const { lhs, rhs } of flat.initializationEquations) {
    sides.push(lhs, rhs)
    // One in solved form gives its unknown's starting value too.
    const [left, right] = [icTarget(lhs), icTarget(rhs)]
    if (left !== null) initial(left, rhs)
    else if (right !== null) initial(right, lhs)
  }
  for (const { state, expr } of flat.fieldIcs) {
    sides.push(expr)
    initial(state, expr)
  }
  for (const side of sides) {
    checkBodyFrames(side, extents, (body, frame) => {
      if (!frame.sets.length)
        throw new FlattenError(
          'A faq without output indices cannot read an array in its body',
          ERROR_CODES.FAQ_ARRAY_BODY,
        )
      written.push([body, frame])
    })
    const [repeated] = repeatedOutputIndices(side)
    if (repeated === undefined) continue
    const { outputs, symbol } = repeated
    throw new FlattenError(repeatedMessage(outputs, symbol), ERROR_CODES.REPEATED_OUTPUT_INDEX, {
      output_idx: outputs,
      symbol,
    })
  }
  for (const [value, frame] of written) {
    // Placing by name refuses an index set the frame lacks. An initial condition
    // was placed when it was split out; a definition keeps the form it has.
    const axes = frame.target === 'initial' ? undefined : namedAxes(frame)
    if (axes !== undefined) {
      refusingForeignSets(frame.name, axes, () => checkSetsInFrame(value, axes))
    }
    const found = shapeMismatch(value, frame, extents, (name) =>
      scalarParameter(flat.parameters[name]),
    )
    if (found === undefined) continue
    throw new FlattenError(
      mismatchMessage(found, frame.name),
      ERROR_CODES.ARRAY_SHAPE_MISMATCH,
      mismatchDetails(found),
    )
  }
}

/** An expression as Typst math, for a message (`printMath` under its own names). */
function showMath(expr: Expression): string {
  return printMath(expr, expressionNames(expr), 'typst')
}

/**
 * Refuse an arrayed unknown whose equations' regions leave an element
 * uncovered, write one twice, or write outside its declared index space
 * (esm-spec §4.9.4 item 2, Q-149), with `equation_count_mismatch`. An unknown
 * one of whose equations has an unanalysable left-hand side is not checked.
 */
function checkArrayCovers(
  flat: FlattenedSystem,
  unknowns: ReadonlyMap<string, FlattenedVariable>,
  arrayed: ReadonlySet<string>,
  writes: readonly (LhsWrite | undefined)[],
): void {
  const regionsOf = new Map<string, WrittenRegion[]>()
  writes.forEach((write, equation) => {
    if (write === undefined || !arrayed.has(write.target) || !unknowns.has(write.target)) return
    const list = regionsOf.get(write.target) ?? []
    list.push({ equation, region: write.region })
    regionsOf.set(write.target, list)
  })
  for (const [name, regions] of regionsOf) {
    const shape = unknowns.get(name)!.shape ?? []
    const sizes = shape.map((set) => intervalSize(flat.indexSets[set]))
    const declared =
      shape.length > 0 && sizes.every((n) => n !== undefined) ? (sizes as number[]) : undefined
    const finding = checkCover(regions, shape.length, declared)
    if (finding === undefined) continue
    const element = elementName(name, finding.element)
    const region = (equation: number): string =>
      `equation ${equation} (${regionName(name, regions.find((r) => r.equation === equation)!.region)})`
    const space = finding.space.map(([lo, hi]) => `${lo}..${hi}`).join(', ')
    const message =
      finding.kind === 'gap'
        ? `no equation writes ${element}`
        : finding.kind === 'overlap'
          ? `${element} is written twice, by ${finding.equations.map(region).join(' and ')}`
          : `${region(finding.equations[0]!)} writes ${element}, outside the index space [${space}]`
    throw new FlattenError(
      `The equations writing the arrayed unknown ${name} do not cover its index space ` +
        `[${space}] exactly once: ${message} (esm-spec §4.9.4)`,
      ERROR_CODES.EQUATION_COUNT_MISMATCH,
      {
        unknown: name,
        cover: finding.kind,
        element: finding.element,
        ...(finding.equations.length > 0 ? { equation_indices: finding.equations } : {}),
      },
    )
  }
}

/**
 * The record-shape rules at flatten (esm-spec §8.5.1): `record_axis_misplaced`,
 * `record_axis_time_invariant_source` and the deprecated written value's
 * agreement (`records_per_sample_invalid`), judged against `couplingEntries`,
 * the `coupling_import`-expanded sequence. An empty record shape is judged
 * here, since no edge can arrive later. Throws a {@link FlattenError} carrying
 * the code and the rule's pointer.
 */
function checkRecordShapes(file: EsmFile, couplingEntries: readonly unknown[]): void {
  const targets = paramToVarTargets(couplingEntries)
  for (const site of forEachParameterUpdate(file, { reactionSystems: true })) {
    const [finding] = recordShapeFindings(file, site, targets, {
      targetsMayArriveLater: false,
      unmountedRefs: false,
    })
    if (finding === undefined) continue
    throw new FlattenError(`${site.path}: ${finding.message}`, finding.code, {
      path: site.path,
      ...finding.details,
    })
  }
}

/**
 * Set each `LoaderField`'s `recordsPerSample` to the number of records its
 * parameter's record shape gives it (esm-libraries-spec "Loader fields"),
 * judged against `couplingEntries`, the `coupling_import`-expanded sequence.
 */
function setLoaderRecordCounts(
  file: EsmFile,
  couplingEntries: readonly unknown[],
  loaderFields: LoaderField[],
): void {
  if (loaderFields.length === 0) return
  const targets = paramToVarTargets(couplingEntries)
  const counts = new Map<string, 1 | 2>()
  for (const site of forEachParameterUpdate(file, { reactionSystems: true })) {
    if (site.rule.kind !== 'data' || counts.has(site.scopedName)) continue
    counts.set(site.scopedName, recordCount(file, site, targets, false))
  }
  for (const field of loaderFields) field.recordsPerSample = counts.get(field.name) ?? 1
}

/**
 * Fold the declared angle scale into every circular-trig argument, so an
 * evaluator receives RADIANS (esm-spec §4.8.3 "Angles are the ONE exception").
 *
 * `deg` is a registry unit at scale π/180, so `sin(theta [deg])` is a
 * CONFORMING document — and before this every binding handed the stored number
 * straight to `sin`, returning `sin(90)` = 0.894 where 1 was meant, with no
 * diagnostic (issue #409). The conversion is exact and has exactly one reading,
 * which is why this half converts where the dimensionless-but-scaled half
 * refuses.
 *
 * **Why here.** `flatten` is the single funnel every evaluator draws from, so
 * one phase here converts for all of them and they cannot diverge. It is NOT on
 * the validation path (`validate` never flattens), so the checker keeps seeing
 * the authored spelling: a rewrite visible to the checker would turn
 * `sin(theta [deg])` into `sin(theta * 0.01745…)`, whose bare literal makes the
 * product UNDETERMINABLE (§4.8.4) and silently disables the very check this
 * change strengthens.
 *
 * The TypeScript binding runs no evaluator, but the flattened form is a
 * CROSS-BINDING artefact pinned by `tests/conformance/flatten`, so it performs
 * the same rewrite at the same place in the pipeline as the bindings that do.
 */
function normalizeFlattenedAngleArguments(flat: FlattenedSystem): void {
  const env = new Map<string, ParsedUnit>()
  for (const group of [flat.stateVariables, flat.parameters, flat.observedVariables]) {
    for (const [name, v] of Object.entries(group)) {
      if (env.has(name) || v.units === undefined || v.units === '') continue
      const parsed = tryParseUnit(v.units)
      if (parsed !== null) env.set(name, parsed)
    }
  }
  // A document that declares no angle at a scale other than 1 cannot be
  // rewritten, so decide that from the DECLARATIONS and walk nothing.
  let scaled = false
  for (const unit of env.values()) {
    if (angleNormalizationFactor(unit) !== null) {
      scaled = true
      break
    }
  }
  if (!scaled) return

  const rewrite = (expr: Expression): Expression => normalizeAngleArguments(expr, env)

  flat.equations = flat.equations.map((eq) => mapContributions(eq, rewrite))
  for (const ic of flat.fieldIcs) ic.expr = rewrite(ic.expr)
  // An initialization equation may read an angle on either side.
  flat.initializationEquations = flat.initializationEquations.map((eq) =>
    mapContributions(eq, rewrite, rewrite(eq.lhs)),
  )
  // Events are rewritten too, although this binding runs no evaluator: the
  // Julia binding exports the flattened form to ModelingToolkit, which does run
  // events, so leaving a `sin(theta [deg])` in an event condition unconverted
  // would put the defect back in the one place a binding still evaluates it —
  // and would make the five flattened forms disagree.
  for (const ev of flat.continuousEvents) {
    ev.conditions = ev.conditions.map(rewrite) as typeof ev.conditions
    for (const a of ev.affects) a.rhs = rewrite(a.rhs)
    for (const a of ev.affect_neg ?? []) a.rhs = rewrite(a.rhs)
  }
  for (const ev of flat.discreteEvents) {
    if (ev.trigger.type === 'condition') ev.trigger.expression = rewrite(ev.trigger.expression)
    for (const a of ev.affects) a.rhs = rewrite(a.rhs)
  }
}

/**
 * Rewrite every `sin`/`cos`/`tan` in `expr` whose argument is an angle at a
 * scale other than 1 so the argument is in RADIANS.
 *
 * IDENTITY-PRESERVING: a subtree in which nothing is rewritten is returned as
 * the SAME object, not a rebuild. `mapChildren` always spreads into a fresh
 * node, and template expansion leaves structurally SHARED sub-expressions, so
 * rebuilding unconditionally would rematerialize a shared DAG as a tree.
 */
function normalizeAngleArguments(expr: Expression, env: Map<string, ParsedUnit>): Expression {
  if (typeof expr !== 'object' || expr === null || Array.isArray(expr)) return expr
  const node = expr as ExpressionNode
  // Children first, so a nested `sin(theta [deg])` inside another argument is
  // converted too.
  let childChanged = false
  const mapped = mapChildren(node, (child) => {
    const rewritten = normalizeAngleArguments(child as Expression, env)
    if (rewritten !== child) childChanged = true
    return rewritten
  })
  const out = childChanged ? mapped : node
  if (out.op === 'sin' || out.op === 'cos' || out.op === 'tan') {
    if (out.args !== undefined && out.args.length === 1) {
      const arg = checkElementDimensions(out.args[0] as Expression, env).dimensions
      const factor = arg === null ? null : angleNormalizationFactor(arg)
      if (factor !== null) {
        return { ...out, args: [{ op: '*', args: [out.args[0], factor] } as ExpressionNode] }
      }
    }
  }
  return out
}
