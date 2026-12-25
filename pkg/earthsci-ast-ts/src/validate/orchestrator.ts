/**
 * Public `validate()` orchestrator: parses/loads an ESM file, runs schema
 * validation, then drives every structural (post-schema) validator and
 * aggregates the results into a {@link ValidationResult}.
 *
 * This module imports the check modules (model-, reaction-, coupling-checks)
 * and shared helpers; the check modules never import back, so there is no cycle.
 */

import { validateInitializationOverdetermination } from './ic-checks.js'
import {
  validateSchema,
  loadDocument,
  findRemovedConstruct,
  ParseError,
  rememberedTemplateApplications,
  SchemaValidationError,
  ROOT_PATH,
  type SchemaError,
} from '../parse.js'
import { EsmMachineryError } from '../lower-expression-templates.js'
import { CircularReferenceError, RefLoadError, resolveSubsystemRefsSync } from '../ref-loading.js'
import { EnumLoweringError } from '../lower-enums.js'
import {
  LosslessJsonParseError,
  CanonicalNonfiniteError,
  losslessJsonParse,
  stripNumericLiterals,
} from '../numeric-literal.js'
import { ERROR_CODES } from '../errors.js'
import { pointerToken } from '../json-pointer.js'
import {
  type UnitWarning,
  dimensionlessLiteralWarnings,
  topLevelScopedUnits,
  validateUnits,
} from '../units.js'
import { forEachComponent } from '../traverse.js'
import type { EsmFile, Model, ReactionSystem } from '../types.js'
import type {
  ValidationError,
  ValidationResult,
  ValidationWarning,
  StructuralError,
} from './types.js'
import { unspecifiedKeys } from '../precision.js'
import { unreadOperatorParams } from './operator-param-checks.js'
import { isInlineModel } from './expr-utils.js'
import {
  coupledTopLevelSystems,
  validateEquationBalance,
  referenceScopeIndex,
  validateReferenceIntegrity,
  validateEventConsistency,
  validatePhysicalConstantUnits,
  validateConversionFactorConsistency,
  validateDefaultUnits,
  validateAggregateJoinKeys,
  validateAggregateJoinSides,
  validateAggregateIndexSets,
  validateRaggedValuesGathered,
  validateRelationalNodesInContinuous,
  validateReservedDeclarationNames,
  validateReservedModelNames,
  validateDeclarationKeys,
  validateDuplicateComponentKeys,
  validateArrayDefaults,
  validateLhsRules,
  systemImplicitNames,
} from './model-checks.js'
import {
  validateBroadcastFns,
  validateArrayBroadcastShapes,
  validateDeclaredShapeCover,
  validateOutputIndices,
  validateFaqBareArrayOperands,
} from './array-checks.js'
import { validateObservedCycles } from './observed-checks.js'
import { validateInlineTests } from './inline-test-checks.js'
import { loadTimeExtents } from './inline-array-shape.js'
import { duplicateNodeIds } from '../reference-resolution.js'
import { validateRecurrenceEquations } from '../recurrence.js'
import {
  validateReactionConsistency,
  validateReactionReferenceIntegrity,
  validateReactionRateUnits,
  validateReactionSystemICs,
} from './reaction-checks.js'
import {
  validateSubsystemRefs,
  validateCouplingIntegrity,
  validateCircularReferences,
  validateConflictingDerivatives,
  validateDataSourceReferences,
  validateRecordsPerSample,
  validateDataSourceExpressions,
  validateCouplingExpressions,
  validateCouplingDomainUnits,
  validateTemporalResolution,
} from './coupling-checks.js'
import { validateVariableBounds } from './bounds-checks.js'

/**
 * Promote the DEFECT-BEARING unit findings to structural errors.
 *
 * The classification is carried on the warning itself (UnitWarning.code, assigned
 * in units.ts beside the message definitions, where the policy is stated in
 * full). Two codes describe a defect in the FILE and are promoted — to two
 * DIFFERENT structural codes, because they are different failures:
 *
 *   - `dimensional_mismatch` → `unit_inconsistency`. A PROVABLE inconsistency
 *     (metres plus kilograms, `log()` of a dimensional quantity, two sides that
 *     cannot agree). Something was proved wrong.
 *   - `unparseable_unit` → `unit_parse_error`. A declared unit string that names
 *     no real unit. NOTHING was proved inconsistent — the declaration is simply
 *     meaningless. Reported at the VARIABLE pointer with the offending
 *     declaration in `details`, exactly as the shared corpus pins
 *     (`tests/invalid/unparseable_unit.esm`).
 *
 * `analysis` warnings stay warnings: a symbolic exponent, an op with no
 * dimensional rule, an unknown variable, a bad arity. Each reports what the
 * CHECKER could not determine — a limit of the analysis, not a defect in the
 * file — and the dimension is left unknown and the check skipped rather than
 * assumed. (An unknown variable is separately a hard `undefined_variable` error,
 * so promoting it here would double-report it.)
 *
 * Promoting to a hard error is what the shared corpus requires:
 * `tests/invalid/expected_errors.json` pins every `units_*.esm` fixture as a
 * STRUCTURAL ERROR (`is_valid: false`), not a warning, at the JSON Pointer the
 * warning already carries.
 */
function promoteUnitWarningsToErrors(warnings: UnitWarning[]): StructuralError[] {
  const errors: StructuralError[] = []
  for (const warning of warnings) {
    // `location` is already a JSON Pointer (units.ts `componentPointer`), so it
    // is used verbatim. Root token is the shared `ROOT_PATH` (the empty-string
    // document-root JSON Pointer), used only
    // when the warning carries no location (consistent with validate()'s catch
    // blocks and parse.ts's schema-error root fallback).
    const path = warning.location ?? ROOT_PATH
    if (warning.code === ERROR_CODES.UNPARSEABLE_UNIT) {
      errors.push({
        path,
        message: warning.message,
        code: ERROR_CODES.UNIT_PARSE_ERROR,
        details: { variable: warning.variable ?? '', units: warning.units ?? '' },
      })
    } else if (warning.code === ERROR_CODES.DIMENSIONAL_MISMATCH) {
      errors.push({
        path,
        message: warning.message,
        code: ERROR_CODES.UNIT_INCONSISTENCY,
        details: { equation: warning.equation || '' },
      })
    } else if (
      warning.code === ERROR_CODES.DEFINITION_UNIT_MISMATCH &&
      warning.severity !== 'warning'
    ) {
      // esm-spec §9.6.12 "Units": a definition whose determinable body unit
      // disagrees with its unit expression (or with the fixed unit expression
      // of `partial` / `integral`) is an error under its own code.
      errors.push({
        path,
        message: warning.message,
        code: ERROR_CODES.DEFINITION_UNIT_MISMATCH,
        details: {},
      })
    }
  }
  return errors
}

/**
 * Main structural validation function. Runs every structural (post-schema)
 * validator over a loaded ESM file and returns the aggregated errors.
 *
 * `authored` is the document as written: it still holds each index set's
 * `size` expression, which the load folds away, so it decides which extents
 * are known at load (esm-spec §6.3).
 */
function performStructuralValidation(esmFile: EsmFile, authored: object): StructuralError[] {
  const errors: StructuralError[] = []
  const extents = loadTimeExtents(esmFile, authored)

  // esm-spec §4.7: an expression-node `id` is unique per document.
  for (const { id, path } of duplicateNodeIds(esmFile)) {
    errors.push({
      path,
      code: ERROR_CODES.DUPLICATE_NODE_ID,
      message: `Expression-node id '${id}' is not unique in the document (esm-spec §4.7)`,
      details: { id },
    })
  }

  // The top-level systems a coupling entry names (`systems`, `from`, `to`):
  // these may reference variables from other systems, so equation balance and
  // reference integrity are relaxed for them.
  const coupledSystems = coupledTopLevelSystems(esmFile)
  const referenceScopes = referenceScopeIndex(esmFile)
  // A document already loaded holds expansions where it was written with
  // applications; `esmFile`, loaded again from it, no longer knows them.
  const authoredRhs = {
    ...rememberedTemplateApplications(esmFile),
    ...rememberedTemplateApplications(authored),
  }

  // The per-component checks of an inline subsystem, at any depth. Balance is
  // counted with the top-level model, and the reserved-name, array-default and
  // left-hand-side checks walk subsystems themselves.
  const validateModelSubsystems = (model: Model, modelPath: string, isCoupled: boolean): void => {
    for (const [subsystemName, subsystem] of Object.entries(model.subsystems ?? {})) {
      if (!isInlineModel(subsystem)) continue
      const subsystemPath = `${modelPath}/subsystems/${pointerToken(subsystemName)}`
      errors.push(...validateInitializationOverdetermination(subsystem, subsystemPath, esmFile))
      errors.push(
        ...validateReferenceIntegrity(subsystem, subsystemPath, esmFile, subsystemName, isCoupled, {
          scopeIndex: referenceScopes,
        }),
      )
      errors.push(...validateEventConsistency(subsystem, subsystemPath, isCoupled))
      errors.push(...validatePhysicalConstantUnits(subsystem, subsystemPath))
      errors.push(...validateConversionFactorConsistency(subsystem, subsystemPath))
      errors.push(...validateDefaultUnits(subsystem, subsystemPath))
      errors.push(...validateAggregateJoinKeys(subsystem, subsystemPath, esmFile))
      errors.push(...validateAggregateJoinSides(subsystem, subsystemPath, esmFile))
      errors.push(...validateAggregateIndexSets(subsystem, subsystemPath, esmFile))
      errors.push(...validateRaggedValuesGathered(subsystem, subsystemPath, esmFile))
      errors.push(...validateRelationalNodesInContinuous(subsystem, subsystemPath))
      errors.push(...validateBroadcastFns(subsystem, subsystemPath))
      errors.push(...validateArrayBroadcastShapes(subsystem, subsystemPath))
      errors.push(...validateDeclaredShapeCover(subsystem, subsystemPath, extents))
      errors.push(...validateOutputIndices(subsystem, subsystemPath))
      errors.push(...validateFaqBareArrayOperands(subsystem, subsystemPath, authoredRhs))
      errors.push(...validateRecurrenceEquations(subsystem, subsystemPath, esmFile))
      errors.push(...validateObservedCycles(subsystem, subsystemPath, esmFile))
      validateModelSubsystems(subsystem, subsystemPath, isCoupled)
    }
  }

  // Validate models. Unresolved SubsystemRef entries are reported by
  // validateSubsystemRefs below. (A data source is not a subsystem from 1.0.0,
  // so there is no longer a loader-shaped entry to skip here.)
  if (esmFile.models) {
    for (const [modelName, model] of Object.entries(esmFile.models)) {
      if (!isInlineModel(model)) continue
      const modelPath = `/models/${pointerToken(modelName)}`
      const isCoupled = coupledSystems.has(modelName)

      // Equation balance exempts a coupled model: its unknowns may be driven by
      // equations another system contributes, so counting locally is meaningless.
      // The count covers the model's inline subsystems too (esm-spec §4.9.4,
      // Q-134), so a subsystem is not counted on its own below.
      if (!isCoupled) {
        errors.push(...validateEquationBalance(model, modelPath))
      }
      errors.push(...validateInitializationOverdetermination(model, modelPath, esmFile))
      // A coupled model IS reference-checked (F-1). It gets exactly one
      // concession over a standalone model: the §6.4 operator placeholder
      // `_var`. An operator-composed model is written against a GENERIC state it
      // does not declare, and `_var` is the RESERVED name for it — substituted
      // with each matching state variable of the target at `operator_compose`
      // time. `validateReferenceIntegrity` credits `_var` when `isCoupled` (see
      // `referenceScopeIndex`), so the model is checked against
      // {its declarations} ∪ {`_var`}. An undefined name anywhere else in a
      // coupled model — a typo, an arbitrary placeholder — is therefore caught,
      // instead of the whole model being waved through by a blanket exemption.
      // `tests/valid/minimal_chemistry.esm`'s `Advection` uses `_var`, as §6.4
      // mandates.
      //
      // A CALLBACK target is likewise checked against its injected names (see
      // `referenceScopeIndex` site 6) — the (k) fix.
      errors.push(
        ...validateReferenceIntegrity(model, modelPath, esmFile, modelName, isCoupled, {
          scopeIndex: referenceScopes,
        }),
      )

      // `isCoupled` also admits the §6.4 `_var` placeholder as an event-affect
      // target.
      errors.push(...validateEventConsistency(model, modelPath, isCoupled))
      errors.push(...validatePhysicalConstantUnits(model, modelPath))
      errors.push(...validateConversionFactorConsistency(model, modelPath))
      errors.push(...validateDefaultUnits(model, modelPath))

      // esm-spec §4.9.1.1. A `variables` key spelled with a globally-scoped
      // name — the independent variable, or the §6.4 `_var` placeholder — is
      // unreachable: both resolve BY NAME ahead of the declaration map, so
      // every reader silently receives the implicit symbol instead of the
      // declared quantity (issue #200). Independent of coupling.
      // Recurses into inline subsystems: a subsystem is a model, and a MOUNTED
      // subsystem is the shape #200 was reported in.
      errors.push(...validateReservedModelNames(model, modelPath, `Model '${modelName}'`, esmFile))
      // esm-spec §6.3: inline array data is a shaped variable's value, so on a
      // variable with no `shape` it has nothing to fill, and on a shaped one it
      // must match that shape.
      errors.push(...validateArrayDefaults(model, modelPath, extents))
      // esm-spec §6.3.1: what an equation's left-hand side may name.
      errors.push(...validateLhsRules(model, modelPath, modelName, esmFile))

      // (F-6) Static `faq` semantics decidable from this document alone:
      // a value-equality join key of a non-comparable type, an index-set range
      // naming an undeclared set, and a relational (value-invention) node that
      // reads continuous state. Independent of coupling, so run on every model.
      errors.push(...validateAggregateJoinKeys(model, modelPath, esmFile))
      errors.push(...validateAggregateJoinSides(model, modelPath, esmFile))
      errors.push(...validateAggregateIndexSets(model, modelPath, esmFile))
      errors.push(...validateRaggedValuesGathered(model, modelPath, esmFile))
      errors.push(...validateRelationalNodesInContinuous(model, modelPath))

      // esm-spec §4.3.4. Two rules about ARRAY-LEVEL expressions, both static:
      // a `broadcast` node's `fn` must name a scalar operator at an arity that
      // operator admits (`invalid_broadcast_fn`), and an operand of an
      // array-level expression must be alignable to the result by index-set
      // NAME (`array_shape_mismatch`). Independent of coupling — an operand
      // carrying an axis the result lacks is unalignable however the model is
      // wired — so both run on every model.
      errors.push(...validateBroadcastFns(model, modelPath))
      errors.push(...validateArrayBroadcastShapes(model, modelPath))
      errors.push(...validateDeclaredShapeCover(model, modelPath, extents))
      errors.push(...validateOutputIndices(model, modelPath))
      errors.push(...validateFaqBareArrayOperands(model, modelPath, authoredRhs))

      // esm-spec §4.3.1.1. A causal self-reference (recurrence): an equation
      // defining an array-shaped unknown whose RHS `faq` body reads the
      // array being defined, strictly earlier along ONE output axis. This
      // binding evaluates no array numerics, so the well-foundedness check IS
      // its whole implementation of the construct — and CONFORMANCE_SPEC
      // §5.19.5 gives a non-executing binding exactly the same rejection duty as
      // an executing one. `esmFile` is needed because a frame symbol's bounds
      // come from the `index_sets` registry, which is document-scoped.
      errors.push(...validateRecurrenceEquations(model, modelPath, esmFile))

      // esm-spec §4.9.6. The companion rule to the one above: a cycle among the
      // model's OBSERVED definitions, where the recurrence self-edge just
      // exempted is precisely the edge that is NOT one of these. Decidable from
      // the equations alone and INTRA-model — a cycle closed by this model's own
      // observeds is a cycle however the model is wired into a coupling — so it
      // runs unconditionally, outside the `isCoupled` relaxation that equation
      // balance gets.
      errors.push(...validateObservedCycles(model, modelPath, esmFile))

      validateModelSubsystems(model, modelPath, isCoupled)
    }
  }

  // Validate reaction systems. Unresolved SubsystemRef entries are reported by
  // validateSubsystemRefs below; they carry no species/reactions to validate.
  if (esmFile.reaction_systems) {
    // The document-wide part of every rate check's scoped-reference environment.
    const scopedTopLevel = topLevelScopedUnits(esmFile)
    // The checks of a reaction system and of its inline subsystems, at any
    // depth. An unresolved SubsystemRef carries no species or reactions to
    // check; validateSubsystemRefs reports it.
    const validateReactionSystemTree = (
      systemName: string,
      reactionSystem: ReactionSystem,
      systemPath: string,
      implicit: ReadonlySet<string>,
    ): void => {
      // esm-spec §4.9.1.1, the same rule as for a model's `variables`: a
      // species and a reaction parameter become symbols of the derived ODE
      // system exactly as a `variables` entry does (§7.4), so all three
      // declaration maps collide with the globally-scoped names identically.
      errors.push(
        ...validateReservedDeclarationNames(
          reactionSystem.species,
          `${systemPath}/species`,
          `Reaction system '${systemName}'`,
          'species',
          esmFile,
        ),
        ...validateReservedDeclarationNames(
          reactionSystem.parameters,
          `${systemPath}/parameters`,
          `Reaction system '${systemName}'`,
          'parameter',
          esmFile,
        ),
      )

      errors.push(...validateReactionConsistency(reactionSystem, systemPath))
      errors.push(
        ...validateReactionReferenceIntegrity(reactionSystem, systemPath, esmFile, implicit),
      )
      errors.push(...validateReactionRateUnits(reactionSystem, systemPath, esmFile, scopedTopLevel))
      errors.push(...validateReactionSystemICs(reactionSystem, systemName, systemPath))
      // §4.3.4: a reaction system's `constraint_equations` and event bodies are
      // expression positions like any other, so a `broadcast` node hiding in
      // one gets the same `fn` check. (Species have no `shape`, so the
      // index-set alignment rule has nothing to bind to here.)
      errors.push(...validateBroadcastFns(reactionSystem, systemPath))

      for (const [key, subsystem] of Object.entries(reactionSystem.subsystems ?? {})) {
        if ('ref' in subsystem) continue
        validateReactionSystemTree(
          `${systemName}.${key}`,
          subsystem,
          `${systemPath}/subsystems/${pointerToken(key)}`,
          implicit,
        )
      }
    }
    for (const [systemName, reactionSystem] of Object.entries(esmFile.reaction_systems)) {
      if ('ref' in reactionSystem) continue
      validateReactionSystemTree(
        systemName,
        reactionSystem,
        `/reaction_systems/${pointerToken(systemName)}`,
        systemImplicitNames(esmFile, systemName),
      )
    }
  }

  // Validate subsystem ref resolution
  errors.push(...validateSubsystemRefs(esmFile))

  // Validate coupling integrity
  errors.push(...validateCouplingIntegrity(esmFile))

  // A species a model equation and a reaction both determine
  // (esm-libraries-spec §4.7.5).
  errors.push(...validateConflictingDerivatives(esmFile))

  // Check for circular cross-model references
  errors.push(...validateCircularReferences(esmFile))

  // A variable's `lb` / `ub` (esm-spec §6.3.2), in every model and inline
  // subsystem at any depth.
  errors.push(...validateVariableBounds(esmFile))

  // Every parameter `update.source` names a declared data source.
  errors.push(...validateDataSourceReferences(esmFile))
  // Record axes and the deprecated `records_per_sample` (esm-spec §8.5.1).
  errors.push(...validateRecordsPerSample(esmFile))

  // (h) sites 9-11: the expression positions outside any component — a
  // parameter's `update.from.unit_conversion`, a coupling `transform`, a
  // connector equation.
  errors.push(...validateDataSourceExpressions(esmFile))
  errors.push(...validateCouplingExpressions(esmFile))

  // (F-6) Reject an identity variable_map coupling whose endpoints carry
  // declared, different units (esm-spec §4.7.6).
  errors.push(...validateCouplingDomainUnits(esmFile))

  // Validate temporal resolution in data sources
  errors.push(...validateTemporalResolution(esmFile))

  // esm-spec §6.6.2, §6.6.3, §6.6.5: an inline test's assertion targets, override
  // keys, assertion ranks and coords, and the shape of inline array overrides.
  errors.push(...validateInlineTests(esmFile, extents))

  return errors
}

/**
 * Structured error code for an exception thrown by a load* entry point. Explicit mapping
 * (rather than deriving a code from the constructor name) so the codes are
 * stable strings that renames cannot silently change.
 */
function loadErrorCode(error: Error): string {
  // A ref that would not resolve carries the canonical code the resolver decided
  // on (`unresolved_subsystem_ref` when the target is missing or unreadable,
  // `ambiguous_subsystem_ref` when it holds more than one component) — the
  // resolver is the only layer that opened the file, so it is the only layer that
  // can tell those apart.
  if (error instanceof RefLoadError) return error.code
  if (error instanceof CircularReferenceError) return ERROR_CODES.CIRCULAR_DEPENDENCY
  if (error instanceof SchemaValidationError) return ERROR_CODES.SCHEMA_VALIDATION_ERROR
  // `parse_error`, or the code the wire boundary named (`removed_op`).
  if (error instanceof ParseError) return error.code
  if (error instanceof EsmMachineryError) return ERROR_CODES.EXPRESSION_TEMPLATE_ERROR
  if (error instanceof EnumLoweringError) return ERROR_CODES.ENUM_LOWERING_ERROR
  if (error instanceof LosslessJsonParseError) return ERROR_CODES.JSON_PARSE_ERROR
  if (error instanceof CanonicalNonfiniteError) return ERROR_CODES.NONFINITE_NUMBER
  return ERROR_CODES.LOAD_ERROR
}

/**
 * Convert a SchemaError to our ValidationError format
 */
function convertSchemaError(error: SchemaError): ValidationError {
  return {
    path: error.path,
    message: error.message,
    code: error.keyword,
    details: {
      keyword: error.keyword,
    },
  }
}

/**
 * Options for {@link validate}.
 */
export interface ValidateOptions {
  /**
   * Base directory that relative `{ref}` targets and `operator_imports`
   * resolve against — normally the directory of the file being validated.
   *
   * WITHOUT it, `validate()` does no file I/O: it cannot open a ref target, so it
   * cannot know whether that target exists, and every `{ref}` subsystem is
   * reported as `unresolved_subsystem_ref`. That is a truthful answer (the
   * document has an unresolved mount) but a useless one for a caller who has the
   * file on disk and simply wants it validated — and it makes every subsystem-ref
   * and template-import pin in the shared corpus unsatisfiable, because a
   * MISSING target and a PRESENT one produce the identical verdict.
   *
   * WITH it, refs are resolved (recursively, including the §4.7 index-set merge
   * and §9.7 template machinery) before structural validation runs: a present
   * target validates through, and a missing one yields `unresolved_subsystem_ref`
   * — the two are now distinguishable, which is the whole point.
   *
   * Only LOCAL paths resolve here, because `validate()` is synchronous and
   * `fetch` cannot be awaited; a remote (`http(s)://`) ref is reported as
   * unresolved with a message pointing at the async `resolveSubsystemRefs()`.
   */
  basePath?: string
}

/**
 * Validate a TYPED ESM DOCUMENT and return a structured validation result.
 *
 * API_SPEC.md §8 item 13: `validate` takes a typed document in EVERY binding.
 * To validate JSON text, call {@link validateText}.
 *
 * Passing a string is rejected at compile time by the signature and at runtime
 * by an explicit guard, rather than silently doing something else.
 *
 * @param document - a loaded ESM document (or a plain object of the same shape)
 * @param options - Optional {@link ValidateOptions}; pass `basePath` to let
 *   relative `{ref}` / template-import targets be opened and resolved.
 * @returns ValidationResult with validation status and errors
 */
export function validate(
  document: EsmFile | object,
  options: ValidateOptions = {},
): ValidationResult {
  if (typeof document === 'string') {
    throw new TypeError(
      'validate() takes a typed ESM document, not JSON text. ' +
        'Use validateText(text) to validate a JSON string.',
    )
  }
  return validateAny(document, options)
}

/**
 * Validate ESM JSON **text**: parse it, then run {@link validate} on the result.
 *
 * A malformed document does not throw — it comes back as a `ValidationResult`
 * carrying a single `json_parse_error` schema error, the same envelope the old
 * string-accepting `validate()` produced.
 *
 * The canonical name is `validate_text` (API_SPEC.md §8 item 13). There is no
 * `validatePath` counterpart in this binding: `@earthsciml/ast` is built for
 * the browser as well as Node, and the package has no filesystem story on the
 * public surface for a synchronous read. Read the file yourself and call
 * `validateText`, passing `basePath` so relative `{ref}` targets still resolve.
 */
export function validateText(text: string, options: ValidateOptions = {}): ValidationResult {
  return validateAny(text, options)
}

function validateAny(data: string | object, options: ValidateOptions = {}): ValidationResult {
  const schema_errors: ValidationError[] = []
  const structural_errors: ValidationError[] = []
  const unit_warnings: UnitWarning[] = []
  const warnings: ValidationWarning[] = []

  try {
    let parsedData: object

    // Parse JSON if string, routing through the same `losslessJsonParse`
    // machinery `loadString()` uses rather than a divergent bare `JSON.parse`. The
    // tagged int/float leaves it produces are immediately stripped back to
    // plain JS numbers (`stripNumericLiterals`) so this non-canonical surface
    // (schema validation + `loadDocument(object)` below both expect plain numbers) is
    // unchanged from the previous `JSON.parse` result. A parse failure is
    // mapped to the historical `json_parse_error` envelope below — same `code`,
    // `path`, `details` shape, and `Invalid JSON: ` prefix — so the emitted
    // malformed-input diagnostic stays in the shape callers and
    // `validate.test.ts` expect.
    if (typeof data === 'string') {
      try {
        parsedData = stripNumericLiterals(losslessJsonParse(data)) as object
      } catch (e: unknown) {
        const error = e as Error
        return {
          is_valid: false,
          schema_errors: [
            {
              path: ROOT_PATH,
              message: `Invalid JSON: ${error.message}`,
              code: ERROR_CODES.JSON_PARSE_ERROR,
              details: { error: error.message },
            },
          ],
          structural_errors: [],
          unit_warnings: [],
          warnings: [],
        }
      }
    } else {
      parsedData = data
    }

    // A removed op or block is refused by name ahead of schema validation, as
    // the loader does: the schema no longer describes its fields, so it would
    // otherwise surface as a pile of shape errors instead of `removed_op`.
    const removed = findRemovedConstruct(parsedData)
    if (removed !== null) {
      return {
        is_valid: false,
        schema_errors: [
          {
            path: removed.path === '' ? ROOT_PATH : removed.path,
            message: removed.message,
            code: ERROR_CODES.REMOVED_OP,
            details: {},
          },
        ],
        structural_errors: [],
        unit_warnings: [],
        warnings: [],
      }
    }

    // Validate against schema
    const schemaErrors = validateSchema(parsedData)
    schema_errors.push(...schemaErrors.map(convertSchemaError))

    // esm-spec §4.9.1.3, §4.9.1.5, §4.9.1.6. A dotted or empty declaration
    // key, or a dotted independent variable, fails the schema too, which skips
    // every structural check below, so these run on the authored document ahead
    // of that gate.
    structural_errors.push(...validateDeclarationKeys(parsedData))
    // esm-spec §4.9.1.4: a model and a reaction system sharing a key. The
    // schema cannot see it, but it sits with its §4.9.1.3 sibling so the
    // finding does not depend on the rest of the document loading.
    const collisions = validateDuplicateComponentKeys(parsedData)
    structural_errors.push(...collisions)

    // The loader refuses a shared namespace before resolving components.
    if (schema_errors.length === 0 && collisions.length === 0) {
      try {
        // Schema validation already ran above; collect unit warnings
        // from the load pipeline instead of re-running validateUnits.
        const esmFile = loadDocument(parsedData, {
          assumeValid: true,
          // Not a load: the caller's own load gave any deprecation warnings.
          warn: false,
          basePath: options.basePath,
          onUnitWarning: (warning) => unit_warnings.push(warning),
        })

        // `loadDocument` re-derives the document from its ENUMERABLE fields, and
        // the coupling-import base a loader recorded is a non-enumerable sidecar
        // (esm-spec §10.10 -> §4.7), so it does not survive that round trip.
        // Carry it across when the caller passed no `basePath` of its own, or
        // `validate(loadPath(p))` would resolve the document's relative imports
        // against the working directory — the defect the sidecar exists to
        // prevent — and silently check nothing.
        const carriedBase = (parsedData as EsmFile).couplingImportBase
        if (esmFile.couplingImportBase === undefined && carriedBase !== undefined) {
          Object.defineProperty(esmFile, 'couplingImportBase', {
            value: carriedBase,
            enumerable: false,
            writable: true,
            configurable: true,
          })
        }

        // With a `basePath`, open and inline the `{ref}` mounts before checking
        // anything: an unresolved stub declares no variables, so validating
        // around one reports phantom `unresolved_scoped_ref`s for names the
        // mounted component really does provide. A failure here (missing target,
        // ambiguous target, cycle) is a real diagnostic and is reported with the
        // resolver's own code by the catch below.
        if (options.basePath !== undefined) {
          let mounts = false
          forEachComponent(
            esmFile,
            (visit) => {
              if (visit.isReference) mounts = true
            },
            { recurse: true },
          )
          resolveSubsystemRefsSync(esmFile, options.basePath)
          // The load-time dimensional pass ran BEFORE the mounts were inlined, so
          // it saw every `{ref}` as an opaque stub and every reference across a
          // mount edge as undeterminable. A mounted component is the same as an
          // inline one after resolution (esm-spec §4.7), and a scoped reference
          // carries its target's declared units (§4.8.4, EarthSciAST#414), so
          // re-run the pass on the resolved document.
          if (mounts) unit_warnings.splice(0, unit_warnings.length, ...validateUnits(esmFile))
        }

        // Perform structural validation
        structural_errors.push(...performStructuralValidation(esmFile, parsedData))

        // Promote unit incompatibility warnings to structural errors
        structural_errors.push(...promoteUnitWarningsToErrors(unit_warnings))
        // A `definition_unit_mismatch` promoted above is an error, not a
        // warning: only its warning form (an undeterminable body) stays here.
        for (let i = unit_warnings.length - 1; i >= 0; i--) {
          const w = unit_warnings[i]!
          if (w.code === ERROR_CODES.DEFINITION_UNIT_MISMATCH && w.severity !== 'warning') {
            unit_warnings.splice(i, 1)
          }
        }

        // Bare numeric literals read as dimensionless (esm-spec §4.8.6):
        // warnings only at this stage, added after the promotion above so they
        // can never become errors or change `is_valid`. A failure in the pass
        // is an `analysis` unit warning, as a failed unit check is, and never
        // reaches the catch below that reports a structural error.
        try {
          unit_warnings.push(...dimensionlessLiteralWarnings(esmFile))
        } catch (e: unknown) {
          unit_warnings.push({
            message: `Error checking dimensionless literals: ${e instanceof Error ? e.message : String(e)}`,
            code: ERROR_CODES.ANALYSIS,
            location: ROOT_PATH,
          })
        }

        // An unspecified variable used directly as an equality or join key
        // (esm-spec §11.3.3 P8): advisory.
        for (const site of unspecifiedKeys(esmFile)) {
          warnings.push({ code: ERROR_CODES.KEY_PRECISION_UNSPECIFIED, ...site })
        }
        // An operator parameter its body never names (esm-spec §9.6.1):
        // advisory.
        for (const site of unreadOperatorParams(parsedData, esmFile)) {
          warnings.push({ code: ERROR_CODES.OPERATOR_PARAM_UNREAD, ...site })
        }
      } catch (e: unknown) {
        const error = e as Error
        structural_errors.push({
          // A resolver failure knows WHICH MOUNT broke, so report it there
          // (`/models/ClimateModel/subsystems/Atm`) rather than at the document
          // root — that is the path the shared corpus pins.
          path: error instanceof RefLoadError ? error.path : ROOT_PATH,
          message: error.message || String(e),
          code: loadErrorCode(error),
          details: {
            exception_type: error.constructor.name,
            error: error.message || String(e),
          },
        })
      }
    }
  } catch (e: unknown) {
    // Unexpected error
    const error = e as Error
    return {
      is_valid: false,
      schema_errors: [
        {
          path: ROOT_PATH,
          message: `Validation failed with unexpected error: ${error.message || String(e)}`,
          code: ERROR_CODES.UNEXPECTED_ERROR,
          details: {
            exception_type: error.constructor.name,
            error: error.message || String(e),
          },
        },
      ],
      structural_errors: [],
      unit_warnings: [],
      warnings: [],
    }
  }

  return {
    is_valid: schema_errors.length === 0 && structural_errors.length === 0,
    schema_errors,
    structural_errors,
    unit_warnings,
    warnings,
  }
}
