/**
 * Unit parsing and dimensional analysis for ESM format
 *
 * This module implements unit string parsing and dimensional consistency
 * checking following the ESM specification Section 3.3.1. It shares its
 * canonical representation (`CanonicalDims` + `ParsedUnit`) with
 * `unit-conversion.ts`, so derived units like `cm`, `J`, `Pa` collapse to
 * their SI-base decomposition (`m`, `kg·m²·s⁻²`, `kg·m⁻¹·s⁻²`) with a scale
 * factor rather than being treated as independent dimensions.
 */

import type {
  Equation,
  Expression,
  ExpressionNode,
  EsmFile,
  Model,
  ReactionSystem,
} from './types.js'
import {
  ExactScale,
  exponentRatio,
  type CanonicalDims,
  type ParsedUnit,
  parseUnitForConversion,
  UnitConversionError,
} from './unit-conversion.js'
import { isNumericLiteral } from './numeric-literal.js'
import {
  getOpInfo,
  isRewriteTargetDerivative,
  REWRITE_TARGET_DERIVATIVE_ARITY,
} from './op-registry.js'
import { forEachComponent, forEachEquation, isReferenceStub } from './traverse.js'
import { observedDefinitions } from './classification.js'
import { boundLoopSymbols, inLeftHandFrame } from './expression.js'
import { ERROR_CODES } from './errors.js'
import { pointerToken, qualifiedName } from './json-pointer.js'

export type { CanonicalDims, ParsedUnit } from './unit-conversion.js'

/**
 * A single dimensional-analysis diagnostic: the message plus the classification
 * decided AT THE POINT it was raised (see {@link UnitWarning.code}). The code is
 * explicit rather than recovered from the prose, so rewording a message can
 * never silently flip a warning between `analysis` and `dimensional_mismatch`.
 */
export interface UnitDiagnostic {
  message: string
  code: UnitWarning['code']
  /** `'warning'` for a finding that never invalidates (see {@link UnitWarning.severity}). */
  severity?: 'warning'
}

/**
 * Result of dimensional analysis for a single expression.
 */
export interface UnitResult {
  /**
   * The expression's canonical dimension, or `null` when it is INDETERMINATE.
   *
   * `null` is not "dimensionless" — it is "this analysis cannot say", and it is
   * the value returned for an unknown variable, an unparseable unit
   * declaration, and any operator whose dimensional semantics this module does
   * not model (an faq under `reduce: "*"` with a dimensional body, ...).
   * Keeping the two apart is what stops a structural op from being *assumed*
   * dimensionless and thereby manufacturing a false mismatch against a
   * dimensional operand. `null` propagates through every combining rule, and a
   * comparison against `null` is never a mismatch — it is simply skipped, which
   * mirrors the Go reference (`PropagateDimension` returns `nil, nil`).
   */
  dimensions: ParsedUnit | null
  /** Message-only view, for the public `checkDimensions` API and callers that
   *  inspect warning prose. */
  warnings: string[]
  /** Structured view of {@link warnings}: each message with its explicit
   *  classification. `validateUnits` uses these codes (not a prose regex) to
   *  decide which warnings `validate()` promotes to errors. */
  diagnostics: UnitDiagnostic[]
}

/**
 * Dimensional-consistency warning emitted during file-level validation.
 */
export interface UnitWarning {
  message: string
  /**
   * Structured finding kind, and the whole of the severity policy.
   *
   * A unit finding is either a DEFECT IN THE FILE — which invalidates the
   * document — or a limit of the ANALYSIS, which does not. The classification is
   * decided AT THE POINT the finding is raised (never recovered later from the
   * prose, so rewording a message can never silently change its severity), and
   * `validate()` promotes exactly the defect-bearing codes to
   * `unit_inconsistency` structural errors.
   *
   * - `dimensional_mismatch` — a PROVABLE inconsistency: metres added to
   *   kilograms, `log()` of a dimensional quantity, an equation whose sides
   *   cannot agree. The file is wrong. → HARD ERROR.
   * - `unparseable_unit` — a declared unit string that does not denote a real
   *   unit (`"not_a_unit"`). A unit that names nothing is not an ambiguity to be
   *   worked around; the declaration is meaningless, and that is a defect in the
   *   FILE, not in the checker. → HARD ERROR. (Which is why the registry in
   *   `unit-conversion.ts` must not be missing real units — under this policy a
   *   registry gap is a false rejection.)
   * - `analysis` — the checker cannot DETERMINE a dimension: a symbolic
   *   exponent (`x^n`, whose dimension depends on `n`'s runtime value), an
   *   operator with no dimensional rule (an open-tier op), a malformed
   *   arity, an unknown variable. Genuinely undeterminable — a statement
   *   about the checker, not the file. → WARNING, and the dimension is
   *   reported UNKNOWN and the check SKIPPED, never assumed dimensionless.
   *
   * - `units_dimensionless_literal_mismatch` — a check site that the current
   *   neutral-literal rule passes or skips fails once a nonzero bare numeric
   *   literal is read as dimensionless at scale 1 (esm-spec §4.8.6). Emitted by
   *   {@link dimensionlessLiteralWarnings}, never by `validateUnits`. →
   *   WARNING at this stage; it becomes an error in a future version of EarthSciAST.
   *
   * An unknown VARIABLE is an `analysis` finding here and nothing more: it is
   * separately a hard `undefined_variable` error, so the units layer does not
   * double-report it.
   */
  code:
    | 'dimensional_mismatch'
    | 'unparseable_unit'
    | 'analysis'
    | 'units_dimensionless_literal_mismatch'
    | 'definition_unit_mismatch'
  /**
   * `definition_unit_mismatch` (esm-spec §9.6.12 "Units") is an ERROR when a
   * definition's body unit is determinable and disagrees with its unit
   * expression (or with the fixed unit expression of `partial` /
   * `integral`), and a WARNING, marked `'warning'` here, when the body's unit
   * is undeterminable so the two cannot be compared. `validate()` promotes
   * only the error.
   */
  severity?: 'warning'
  location?: string
  equation?: string
  /** For `unparseable_unit`: the declaration at fault. `validate()` promotes the
   *  finding to a `unit_parse_error` structural error and reports these verbatim
   *  as its `details`, which the shared corpus pins. */
  variable?: string
  units?: string
}

/**
 * Non-throwing arity check driven by the op-registry bounds — the single
 * source of truth — instead of hardcoding the count per case. Returns the
 * units-style warning message when `count` violates `op`'s registered arity, or
 * `null` when it is within bounds. `label` supplies the operator's display form
 * (which varies: `Division`, `Derivative D()`, `atan2()`, a bare comparison
 * symbol, ...), keeping the exact
 * "<label> requires exactly|at least N argument(s), got M" wording. Returns
 * `null` for an unregistered op (those cases carry no arity check).
 */
function arityWarning(op: string, label: string, count: number): string | null {
  const arity = getOpInfo(op)?.arity
  if (!arity) return null
  const { min, max } = arity
  if (count >= min && (max === null || count <= max)) return null
  const bound = max === null ? `at least ${min}` : `exactly ${min}`
  return `${label} requires ${bound} argument${min === 1 ? '' : 's'}, got ${count}`
}

function dimensionless(): ParsedUnit {
  return { dims: {}, scale: 1, exact: ExactScale.one() }
}

/**
 * The ANGLE dimension — one radian.
 *
 * `rad` is an AXIS of this dimension vector (mirroring Go's
 * `m kg s mol K A cd rad`), so an angle is a dimension in its own right and NOT
 * dimensionless. This is the result type of the inverse circular functions
 * (`asin`/`acos`/`atan`/`atan2`), and it is exactly what the corresponding
 * `"rad"` declaration parses to — which is what makes
 * `solar_zenith_angle: "rad" = acos(cos_zenith)` typecheck.
 */
function angle(): ParsedUnit {
  return { dims: { rad: 1 }, scale: 1, exact: ExactScale.one() }
}

/**
 * Parse a unit string into canonical SI dimensions plus scale factor, or return
 * `null` when the string cannot be parsed.
 *
 * This is the fallible companion to {@link parseUnit}: instead of swallowing a
 * parse failure into a dimensionless fallback, it surfaces the failure as
 * `null`. Callers can then leave the variable's dimension UNKNOWN (unbound) and
 * emit a warning, rather than silently manufacturing a dimensionless binding
 * that HIDES real dimensional mismatches — or MANUFACTURES false ones
 * (esm-libraries-spec §3.3.3/§3.4, matching the Julia reference). A
 * `UnitConversionError` (unknown unit name, malformed token, misused offset
 * unit) maps to `null`; any other error is rethrown.
 *
 * `"degree"` / `"degrees"` are resolved by the canonical table as long-form
 * aliases of `deg` (esm-spec §4.8.1), i.e. as the ANGLE axis scaled by π/180 —
 * the reading the Rust, Julia and Python tables carry too.
 */
export function tryParseUnit(unitStr: string): ParsedUnit | null {
  try {
    return parseUnitForConversion(unitStr)
  } catch (err) {
    if (err instanceof UnitConversionError) {
      return null
    }
    throw err
  }
}

/**
 * Parse a unit string into canonical SI dimensions plus scale factor.
 *
 * STRICT: an unparseable unit string is an ERROR. It is never silently
 * collapsed to dimensionless — a dimensionless fallback is a *claim* about the
 * quantity, and a wrong one, which both hides real mismatches (everything
 * compares equal to everything) and manufactures false ones (against genuinely
 * dimensional operands).
 *
 * Callers that must degrade gracefully rather than throw — the validators, which
 * want to leave a dimension UNKNOWN and carry on — use {@link tryParseUnit},
 * which returns `null` instead.
 *
 * @throws {UnitConversionError} on an unknown unit name, a malformed token,
 *   unbalanced parentheses, or a misused offset unit.
 */
export function parseUnit(unitStr: string): ParsedUnit {
  return parseUnitForConversion(unitStr)
}

/**
 * Extract the constant numeric value of an expression, or `null` when it is not
 * a literal. Handles both plain JS numbers and the tagged int/float
 * `NumericLiteral` leaves that the lossless parser produces — a `^` exponent is
 * naturally spelled `2` (int), and matching only the float form is exactly the
 * bug the Rust binding has (audit R6).
 */
function literalValue(expr: Expression): number | null {
  if (typeof expr === 'number') return expr
  if (isNumericLiteral(expr)) return expr.value
  return null
}

/** The numeric `value` of a `const` node, or `null` when it is not a number. */
function numericConstValue(node: ExpressionNode): number | null {
  const value = (node as { value?: unknown }).value
  if (typeof value === 'number') return value
  if (isNumericLiteral(value as Expression)) return (value as { value: number }).value
  return null
}

/**
 * Raise a dimension to a power (`m^2`, `s^-1`, and also `(m^2)^1.5 → m^3`). The
 * scale is raised alongside, so `km^2` stays 1e6 m².
 *
 * DIMENSION EXPONENTS ARE RATIONAL, not integral, so this never fails. Neither
 * the exponent nor the resulting exponents need be whole numbers: `(d^2+r^2)^1.5`
 * (a Mogi/Boussinesq kernel) yields a clean `m^3`, while `sqrt(k)` on a `1/s`
 * rate constant yields `1/s^0.5` — which is precisely the declared unit of an
 * SDE noise intensity in the corpus (`tests/fixtures/sde/*.esm`). Rejecting a
 * half-integer exponent as "not representable" therefore rejected correct
 * physics; under the hard-error severity policy that is a false rejection.
 */
function powerUnit(base: ParsedUnit, exp: number): ParsedUnit {
  const dims: CanonicalDims = {}
  for (const [k, v] of Object.entries(base.dims)) {
    if (v == null || v === 0) continue
    dims[k as keyof CanonicalDims] = v * exp
  }
  pruneZeros(dims)
  return { dims, scale: Math.pow(base.scale, exp), exact: base.exact.power(exp) }
}

/** {@link powerUnit} for an EXACT rational exponent `r.n / r.d`. */
function powerUnitRational(base: ParsedUnit, r: Rational): ParsedUnit {
  const exp = r.n / r.d
  const dims: CanonicalDims = {}
  for (const [k, v] of Object.entries(base.dims)) {
    if (v == null || v === 0) continue
    dims[k as keyof CanonicalDims] = v * exp
  }
  pruneZeros(dims)
  return { dims, scale: Math.pow(base.scale, exp), exact: base.exact.powerRational(r.n, r.d) }
}

/** An exact rational in lowest terms with a positive denominator. */
interface Rational {
  n: number
  d: number
}

function gcd(a: number, b: number): number {
  let x = Math.abs(a)
  let y = Math.abs(b)
  while (y !== 0) [x, y] = [y, x % y]
  return x
}

/**
 * `n/d` reduced, or `null` when either part leaves the safe-integer range
 * (the binding's rational type overflows) or `d` is zero.
 */
function rational(n: number, d: number): Rational | null {
  if (!Number.isSafeInteger(n) || !Number.isSafeInteger(d) || d === 0) return null
  const g = gcd(n, d) || 1
  const sign = d < 0 ? -1 : 1
  return { n: (sign * n) / g + 0, d: Math.abs(d) / g }
}

/**
 * The exact rational value of a CONSTANT-EXPRESSION `^` exponent, or `null`
 * when it does not fold (esm-spec §4.8.3 `^`).
 *
 * It folds when it is a numeric literal (converted exactly as a literal
 * exponent always has been); a `const` that declares no units, or units that
 * are dimensionless at exact scale 1 (`"1"`, `""`, `"dimensionless"`) — its
 * `value` IS the pure number it denotes; or `+`, `*` (one or more operands),
 * `-` (unary negation, or a left fold of two or more) or `/` (exactly two
 * operands, nonzero divisor) over constant expressions, nested to any depth.
 * Anything else — a variable, an expression containing one, a `const` whose
 * unit is dimensional or scaled (`%`), any other op, overflow, division by
 * zero — is SYMBOLIC, and the power stays undeterminable for a dimensional or
 * scaled base (§4.8.4). Mirrors Python's `constant_exponent_value`.
 */
export function constantExponentValue(expr: Expression): Rational | null {
  const literal = literalValue(expr)
  if (literal !== null) return exponentRatio(literal)
  if (typeof expr !== 'object' || expr === null) return null
  const node = expr as ExpressionNode
  if (node.op === 'const') {
    const declared = (node as { units?: string }).units
    if (declared !== undefined) {
      const unit = tryParseUnit(declared)
      if (unit === null || !isDimensionless(unit) || !unit.exact.isOne()) return null
    }
    const value = (node as { value?: unknown }).value
    if (typeof value === 'number') return exponentRatio(value)
    if (isNumericLiteral(value as Expression))
      return exponentRatio((value as { value: number }).value)
    return null
  }
  const args = node.args ?? []
  if (args.length === 0) return null
  const values: Rational[] = []
  for (const a of args) {
    const v = constantExponentValue(a as Expression)
    if (v === null) return null
    values.push(v)
  }
  const add = (a: Rational, b: Rational, sign: 1 | -1): Rational | null =>
    rational(a.n * b.d + sign * b.n * a.d, a.d * b.d)
  switch (node.op) {
    case '+':
    case '-': {
      if (node.op === '-' && values.length === 1) return rational(-values[0].n, values[0].d)
      let acc: Rational | null = values[0]
      for (const v of values.slice(1)) {
        acc = add(acc, v, node.op === '+' ? 1 : -1)
        if (acc === null) return null
      }
      return acc
    }
    case '*': {
      let acc: Rational | null = values[0]
      for (const v of values.slice(1)) {
        acc = rational(acc.n * v.n, acc.d * v.d)
        if (acc === null) return null
      }
      return acc
    }
    case '/':
      if (values.length !== 2 || values[1].n === 0) return null
      return rational(values[0].n * values[1].d, values[0].d * values[1].n)
    default:
      return null
  }
}

/**
 * Check dimensional consistency of an expression.
 *
 * Follows ESM spec Section 3.3.1:
 * - Addition/subtraction: operands must share canonical dimensions
 * - Multiplication: dimensions add (scales multiply)
 * - Division: dimensions subtract (scales divide)
 * - `^` with a constant integer exponent: dimensions scale by the exponent
 * - `sqrt`: dimensions halve
 * - `D(x, wrt=t)`: dimension of x divided by dimension of t
 * - Transcendental functions require dimensionless arguments
 *
 * Returns `dimensions: null` for anything INDETERMINATE (see
 * {@link UnitResult.dimensions}) — an unknown variable, or an operator this
 * module does not model dimensionally. Indeterminate operands never produce a
 * mismatch; only a *provable* inconsistency does.
 */
export function checkDimensions(
  expr: Expression,
  unitBindings: Map<string, ParsedUnit>,
  options: DimensionOptions = {},
): UnitResult {
  return checkDimensionsMemo(expr, unitBindings, new Map(), options)
}

/**
 * Which literal rule {@link checkDimensions} types under.
 */
export interface DimensionOptions {
  /**
   * esm-spec §4.8.6: when `true`, a nonzero bare numeric literal (and a `const`
   * that declares no `units`) is DIMENSIONLESS at scale 1 instead of
   * undeterminable. Zero, in any spelling, stays neutral. Default `false`, the
   * current rule; only the dimensionless-literal warning pass sets it.
   */
  dimensionlessLiterals?: boolean
  /**
   * The operators registry (name → raw definition) the `apply_operator`
   * references of the checked expression resolve against: the enclosing
   * component's (esm-spec §9.6.4 rule 1). A reference's unit is its
   * definition's unit expression when it has one, else its body's unit for the
   * call's bindings (esm-spec §4.8.3, §9.6.12 "Units"). Absent: a reference is
   * undeterminable.
   */
  registry?: Record<string, unknown> | undefined
  /**
   * Names that are bound but have no determinable unit (a definition
   * parameter whose binding is undeterminable, inside its body): their unit is
   * unknown, silently — not an unknown variable.
   */
  opaque?: ReadonlySet<string> | undefined
}

/**
 * The unit of a bare numeric literal (or a unit-less `const`) of `value`:
 * undeterminable under the current rule (esm-spec §4.8.4); under the §4.8.6
 * rule, dimensionless at scale 1 unless it is zero, which stays neutral.
 */
function literalUnit(value: number, options: DimensionOptions): ParsedUnit | null {
  if (!options.dimensionlessLiterals || value === 0) return null
  return dimensionless()
}

/**
 * The EVALUATION-PATH reading of {@link checkDimensions}, used by the angle
 * rewrite (`flatten.ts` `normalizeAngleArguments`): an evaluator that meets
 * `cos(index(lat, i))` with `lat` in `deg` reads a number in degrees, and
 * §4.8.3 requires it converted. The checker now types the array operators
 * itself (rules A1-A6, esm-spec §4.8.3), so the two readings are ONE: this is
 * {@link checkDimensions} under another name, kept so the rewrite and the
 * checker can never disagree about an array element's unit.
 */
export function checkElementDimensions(
  expr: Expression,
  unitBindings: Map<string, ParsedUnit>,
): UnitResult {
  return checkDimensions(expr, unitBindings)
}

/** The ⊕ of an `faq`, read from `semiring` if present, else `reduce` (default `+`). */
type FaqReduce = 'sum' | 'max' | 'min' | 'product' | 'or' | null

function faqReduceKind(node: ExpressionNode): FaqReduce {
  const n = node as { semiring?: unknown; reduce?: unknown }
  if (n.semiring !== undefined && n.semiring !== null) {
    switch (n.semiring) {
      case 'sum_product':
        return 'sum'
      case 'max_product':
      case 'max_sum':
        return 'max'
      case 'min_sum':
        return 'min'
      case 'bool_and_or':
        return 'or'
      default:
        return null
    }
  }
  switch (n.reduce ?? '+') {
    case '+':
      return 'sum'
    case 'max':
      return 'max'
    case 'min':
      return 'min'
    case '*':
      return 'product'
    default:
      return null
  }
}

/**
 * A6: the unit of an `faq` node whose `expr` body has unit `body` (`undefined`
 * when the node has no `expr`). The ⊗ is written by the author inside `expr`,
 * so it is already typed; `join` clauses are key equalities and contribute no
 * factor. What remains is the ⊕ over the contracted indices.
 */
function faqUnit(node: ExpressionNode, body: ParsedUnit | null | undefined): ParsedUnit | null {
  const n = node as { distinct?: unknown; key?: unknown }
  // Value invention: the result is ids / an index set, not a quantity.
  if (n.distinct === true || (n.key !== undefined && n.key !== null)) return null
  if (body === undefined) return null
  switch (faqReduceKind(node)) {
    case 'sum':
    case 'max':
    case 'min':
      return body
    case 'product':
      // The power is the range length, which the checker does not know.
      return body !== null && isPureNumber(body) ? body : null
    case 'or':
      return dimensionless()
    default:
      // An unknown ⊕ spelling; it is rejected elsewhere.
      return null
  }
}

/**
 * The shared rule of `+`-like agreement (A3 `concat`, A4 `makearray`): every
 * DETERMINABLE operand must agree with the first in dimension and in exact
 * scale; undeterminable operands are skipped. Returns the shared unit, or
 * `null` when no operand is determinable.
 */
function agreeingUnit(
  dims: ReadonlyArray<ParsedUnit | null>,
  mismatch: (first: ParsedUnit, other: ParsedUnit, scaleOnly: boolean) => void,
): ParsedUnit | null {
  let first: ParsedUnit | null = null
  for (const other of dims) {
    if (other === null) continue
    if (first === null) {
      first = other
      continue
    }
    if (!dimsEqual(first.dims, other.dims)) mismatch(first, other, false)
    else if (!first.exact.equals(other.exact)) mismatch(first, other, true)
  }
  return first
}

/**
 * Identity-memoized driver behind {@link checkDimensions}. Template expansion
 * stores expanded expressions as shared DAGs
 * (`lower-expression-templates.ts` `substitute`), so a subtree reachable
 * through many parents is analyzed ONCE per walk — the check stays linear in
 * unique nodes. A memo hit reuses the computed `dimensions`; its diagnostics
 * were already reported at the node's first (pre-order-earliest) visit, so
 * they are not duplicated per extra parent. On a freshly-parsed tree (no
 * aliasing) there are no memo hits and behavior is byte-identical to the
 * unmemoized walk. Safe because the analysis is a pure function of the node
 * and the fixed binding environments, and results are never mutated.
 */
function checkDimensionsMemo(
  expr: Expression,
  unitBindings: Map<string, ParsedUnit>,
  memo: Map<object, UnitResult>,
  options: DimensionOptions,
): UnitResult {
  const isNode = typeof expr === 'object' && expr !== null
  if (isNode) {
    const hit = memo.get(expr)
    if (hit !== undefined) {
      return { dimensions: hit.dimensions, warnings: [], diagnostics: [] }
    }
  }
  const res = computeDimensions(expr, unitBindings, memo, options)
  if (isNode) memo.set(expr, res)
  return res
}

function computeDimensions(
  expr: Expression,
  unitBindings: Map<string, ParsedUnit>,
  memo: Map<object, UnitResult>,
  options: DimensionOptions,
): UnitResult {
  const diagnostics: UnitDiagnostic[] = []
  // Record a diagnostic with its classification made EXPLICIT here (not
  // recovered later from the prose). `dimensional_mismatch` is the promotable
  // dimensional-consistency violation; `analysis` is everything else (unknown
  // variables, arity problems, dimensionless-argument checks).
  const warn = (message: string, code: UnitWarning['code']): void => {
    diagnostics.push({ message, code })
  }
  const finish = (dimensions: ParsedUnit | null): UnitResult => ({
    dimensions,
    warnings: diagnostics.map((d) => d.message),
    diagnostics,
  })
  /** The indeterminate result: "this analysis cannot say". */
  const unknown = (): UnitResult => finish(null)

  // A BARE NUMERIC LITERAL has an INDETERMINATE dimension, not a dimensionless
  // one. This is the same principle as the structural-op case below, applied to
  // the one leaf that carries no annotation: you cannot tell from the AST
  // whether `273.15` is a pure number or a temperature offset, whether `0.0224`
  // is a molar volume, whether `-1000` is an activation temperature, or whether
  // `6.022e23` is Avogadro's number. The valid corpus is full of exactly these
  // — implicit-unit constants — and calling them dimensionless manufactured a
  // mismatch on every line that uses one.
  //
  // This matters *because* TS promotes dimensional findings to hard errors (the
  // shared corpus pins every `units_*.esm` fixture as a structural error). A
  // checker that fails the build must not fabricate a dimension it cannot know.
  // The other bindings can afford the dimensionless assumption only because
  // they downgrade the result to a warning.
  //
  // It costs nothing on the pinned invalid corpus: every fixture there states
  // its inconsistency between DECLARED quantities (`length + mass`, `ln(mass)`,
  // `m^kg`), never via a literal. Literals still behave correctly where their
  // meaning IS determined: additively they are neutral and adopt their
  // sibling's dimension (`T - 273.15` → K), and an exponent is read by VALUE
  // (`x^2`). A sum of nothing but literals (`1 + 2`) stays indeterminate.
  //
  // Under the esm-spec §4.8.6 rule (`options.dimensionlessLiterals`) a nonzero
  // literal is dimensionless instead; see {@link literalUnit}.
  if (typeof expr === 'number' || isNumericLiteral(expr)) {
    return finish(literalUnit(literalValue(expr) as number, options))
  }

  if (typeof expr === 'string') {
    const dims = unitBindings.get(expr)
    // A definition parameter with no determinable unit shadows every outer
    // meaning of its spelling, the implicit `t` included.
    if (!dims && options.opaque?.has(expr) === true) return unknown()
    if (!dims && expr === 't') {
      // The implicit independent variable has the time dimension, in seconds
      // (esm-spec §4.9.1). A derivative taken with respect to an undeclared `t`
      // stays undeterminable: the `D` arm reads `unitBindings`, not this.
      return finish({ dims: { s: 1 }, scale: 1, exact: ExactScale.one() })
    }
    if (!dims) {
      // Unknown variable ⇒ UNKNOWN dimension, not dimensionless. Assuming
      // dimensionless here would manufacture mismatches against every
      // dimensional operand it meets.
      warn(`Unknown variable: ${expr}`, ERROR_CODES.ANALYSIS)
      return unknown()
    }
    return finish(dims)
  }

  const node = expr as ExpressionNode
  const op = node.op
  const args = node.args ?? []

  // Walk a sub-expression, recording its findings; returns its unit.
  const walk = (part: Expression): ParsedUnit | null => {
    const r = checkDimensionsMemo(part, unitBindings, memo, options)
    diagnostics.push(...r.diagnostics)
    return r.dimensions
  }

  if (op === 'faq') {
    // A6. The filter (a boolean whose value never reaches the node's unit), the
    // body and any operands are ALWAYS walked for findings (§4.8.3,
    // EarthSciAST#414); the node's unit is decided by its ⊕.
    //
    // A loop symbol hides a variable of the same name (§4.3). It has no
    // declared unit, and is not an unknown variable.
    const symbols = boundLoopSymbols(node)
    let inner = walk
    if (symbols.length > 0) {
      const visible = symbols.some((s) => unitBindings.has(s))
        ? new Map([...unitBindings].filter(([name]) => !symbols.includes(name)))
        : unitBindings
      const opaque = new Set([...(options.opaque ?? []), ...symbols])
      inner = (part) => {
        const r = checkDimensions(part, visible, { ...options, opaque })
        diagnostics.push(...r.diagnostics)
        return r.dimensions
      }
    }
    if (node.filter !== undefined && node.filter !== null) inner(node.filter as Expression)
    const hasExpr = node.expr !== undefined && node.expr !== null
    const body = hasExpr ? inner(node.expr as Expression) : undefined
    for (const arg of args) inner(arg)
    return finish(faqUnit(node, body))
  }

  if (op === 'makearray') {
    // A4. The regions' `values` agree like the operands of `+`: an
    // undeterminable value (a bare literal) is skipped; disagreement between
    // two determinable ones is a provable mismatch.
    for (const arg of args) walk(arg)
    const values = (node.values ?? []) as Expression[]
    const shared = agreeingUnit(values.map(walk), (first, other, scaleOnly) =>
      warn(
        `'makearray' regions must share units, got ${scaleOnly ? formatUnit(first) : formatDims(first.dims)} and ${scaleOnly ? formatUnit(other) : formatDims(other.dims)}`,
        ERROR_CODES.DIMENSIONAL_MISMATCH,
      ),
    )
    return finish(shared)
  }

  if (op === 'broadcast') {
    // A5. The unit of `{op: fn, args}` under the ordinary rules; the synthetic
    // node walks (and reports on) the operands itself.
    if (node.fn === undefined || node.fn === null) {
      for (const arg of args) walk(arg)
      return unknown()
    }
    return finish(walk({ op: node.fn, args } as ExpressionNode))
  }

  // The argument check of an op that requires a pure number (the strict
  // transcendentals and `asin` `acos` `atan`): dimensionless AT SCALE 1 (issue
  // #409). A pure angle meets a pure number here (esm-spec §4.8.3): its `rad`
  // axis is removed and its scale kept, so `rad` passes and `deg` is refused
  // for its scale.
  const requirePureNumberArgument = (arg: ParsedUnit | null): void => {
    if (arg === null) return
    if (isPureAngle(arg)) {
      if (!arg.exact.isOne()) {
        warn(scaledAngleMessage(op, arg.exact), ERROR_CODES.DIMENSIONAL_MISMATCH)
      }
    } else if (!isDimensionless(arg)) {
      warn(
        `${op}() requires dimensionless argument, got ${formatDims(arg.dims)}`,
        ERROR_CODES.DIMENSIONAL_MISMATCH,
      )
    } else if (!isPureNumber(arg)) {
      warn(scaledDimensionlessMessage(op, arg.exact), ERROR_CODES.DIMENSIONAL_MISMATCH)
    }
  }

  if (op === 'apply_operator') {
    return finish(referenceUnit(node, unitBindings, options, walk, diagnostics))
  }

  if (op === 'partial') {
    // esm 2.4.0 (esm-spec §4.2): the fixed unit expression of the defined
    // operator `partial` — `[f]/[wrt]`, resolved or not. Trailing operands
    // never enter it; they are walked for findings only. A coordinate with no
    // declared unit makes the result undeterminable.
    if (args.length === 0) return unknown()
    const f = walk(args[0]!)
    for (const a of args.slice(1)) walk(a)
    const w = axisUnit(unitBindings, node.wrt)
    return f === null || w === null ? unknown() : finish(divideUnits(f, w))
  }

  if (op === 'integral') {
    // esm 2.4.0 (esm-spec §4.2): `integral(f; var: v)` has `[f]·[v]`.
    if (args.length === 0) return unknown()
    const f = walk(args[0]!)
    const v = axisUnit(unitBindings, (node as { var?: unknown }).var)
    return f === null || v === null ? unknown() : finish(multiplyUnits([f, v]))
  }

  const argResults = args.map((arg) => checkDimensionsMemo(arg, unitBindings, memo, options))
  for (const r of argResults) diagnostics.push(...r.diagnostics)

  // `get(i)` is the i-th operand's dimension, or `null` when indeterminate.
  const argDims = argResults.map((r) => r.dimensions)
  const get = (i: number): ParsedUnit | null => argDims[i] ?? null

  switch (op) {
    case '+':
    case '-': {
      // Compare only the operands we actually know; an unknown operand is
      // skipped rather than defaulted. The result is the first known dimension,
      // or unknown if none is (esm-spec §4.8.3, §4.8.4): `x + 0.5 * y` has the
      // unit of `x`, while `1 + 2` is indeterminate, not dimensionless. A unary
      // `+` or `-` therefore carries its operand's unit unchanged.
      //
      // A BARE NUMERIC LITERAL in additive position is dimensionally NEUTRAL,
      // not dimensionless: being indeterminate, it is skipped and adopts the
      // dimension of what it is added to. This is how physical models are
      // actually written — `T - 273.15`, `1 - phi`, `biomass + 0.5` — where the
      // literal silently carries the sibling's unit. It costs no real coverage:
      // a genuine inconsistency (`length + mass`) is between two DECLARED
      // quantities, and is still caught.
      //
      // A pure angle meeting a pure number loses its `rad` axis and keeps its
      // scale (esm-spec §4.8.3), so the agreeing result is the pure number's.
      let first: ParsedUnit | null = null
      for (const other of angleMeetsNumber(argDims)) {
        if (other === null) continue
        if (first === null) {
          first = other
          continue
        }
        if (!dimsEqual(first.dims, other.dims)) {
          warn(
            `Addition/subtraction requires same dimensions, got ${formatDims(first.dims)} and ${formatDims(other.dims)}`,
            ERROR_CODES.DIMENSIONAL_MISMATCH,
          )
        } else if (!first.exact.equals(other.exact)) {
          warn(
            `Addition/subtraction requires the same scale, got ${formatUnit(first)} and ${formatUnit(other)}`,
            ERROR_CODES.DIMENSIONAL_MISMATCH,
          )
        }
      }
      return finish(first)
    }

    case '*': {
      // A single unknown factor makes the whole product unknown.
      if (argDims.some((d) => d === null)) return unknown()
      return finish(multiplyUnits(argDims as ParsedUnit[]))
    }

    case '/': {
      const arity = arityWarning('/', 'Division', argDims.length)
      if (arity) {
        warn(arity, ERROR_CODES.ANALYSIS)
        return unknown()
      }
      const num = get(0)
      const den = get(1)
      if (num === null || den === null) return unknown()
      return finish(divideUnits(num, den))
    }

    case '^':
    case '**':
    case 'pow': {
      const arity = arityWarning('^', 'Exponentiation', argDims.length)
      if (arity) {
        warn(arity, ERROR_CODES.ANALYSIS)
        return unknown()
      }
      const base = get(0)
      const expDims = get(1)

      // A dimensional exponent is always an error (`m^kg` is meaningless),
      // whether or not the base is known.
      if (expDims !== null && !isDimensionless(expDims)) {
        warn(
          `Exponent must be dimensionless, got ${formatDims(expDims.dims)}`,
          ERROR_CODES.DIMENSIONAL_MISMATCH,
        )
        return unknown()
      }

      if (base === null) return unknown()
      // A dimensionless base of scale 1 stays exactly that under any exponent,
      // so a non-constant exponent is only a problem for a DIMENSIONAL or SCALED
      // base (`x^2` with `x` in `%` has scale 1/10000).
      if (isDimensionless(base) && base.exact.isOne()) return finish(dimensionless())

      const expValue = literalValue(args[1])
      // A CONSTANT-EXPRESSION exponent (`3/2`, `-(1)`, a unit-1 `const`) is
      // read by VALUE exactly like a literal of the same value (esm-spec §4.8.3
      // `^`); only an exponent that does not fold is symbolic.
      const folded = expValue === null ? constantExponentValue(args[1]) : null
      if (folded !== null) return finish(powerUnitRational(base, folded))
      if (expValue === null) {
        // A SYMBOLIC exponent on a dimensional base is INDETERMINATE, not
        // wrong. `k * [X]^n` — a rate law with a fitted reaction order — is
        // ordinary earth-science chemistry (tests/valid/expr_graphs_variable_deps.esm
        // writes exactly `k2 * x^alpha * z^beta`), and no dimension can be
        // computed for it without knowing `n`. "Cannot compute" is not a defect
        // in the file, so this is an `analysis` remark and never promoted to an
        // error — the same principle as the structural-op default arm below.
        // (A DIMENSIONAL exponent, `m^kg`, is a different rule and stays a
        // provable mismatch — see just above.)
        warn(
          `Cannot determine the unit of a non-literal exponent applied to a dimensional or scaled quantity (base has ${formatUnit(base)})`,
          ERROR_CODES.ANALYSIS,
        )
        return unknown()
      }
      // Any literal exponent is rational, and a rational dimension exponent is
      // legal (see powerUnit) — so there is no "non-integer dimension" failure
      // mode left to report here.
      return finish(powerUnit(base, expValue))
    }

    case 'D': {
      // A REWRITE-TARGET `D` may carry trailing auxiliary boundary operands after
      // `args[0]` (esm-spec §4.2 "Arity of `D`"); the dimensional rule reads
      // `args[0]` alone and must not report them as an arity defect. The
      // structural time derivative stays strictly unary.
      const arity = isRewriteTargetDerivative(node)
        ? args.length < REWRITE_TARGET_DERIVATIVE_ARITY.min
          ? `Derivative D() requires at least ${REWRITE_TARGET_DERIVATIVE_ARITY.min} argument, got ${args.length}`
          : null
        : arityWarning('D', 'Derivative D()', args.length)
      if (arity) {
        warn(arity, ERROR_CODES.ANALYSIS)
        return unknown()
      }
      const operand = get(0)
      if (operand === null) return unknown()
      const timeVar = node.wrt || 't'
      const timeDims = unitBindings.get(timeVar)
      // An UNDECLARED independent variable has an unknown dimension, so the
      // derivative's dimension is unknown too. Defaulting to seconds here was a
      // false-positive factory: in a nondimensionalized model (state and RHS
      // both declared "1", `t` undeclared) it manufactured `1/s` on the left
      // against `1` on the right and reported a mismatch in a perfectly valid
      // file. The equation-level rule in `validateUnits`
      // (`derivativeTimeMismatch`) still catches a derivative equation that NO
      // choice of time unit could reconcile, so dropping the assumption costs
      // no real coverage.
      if (timeDims === undefined) return unknown()
      return finish(divideUnits(operand, timeDims))
    }

    // ----------------------------------------------------------------------
    // The transcendental functions split THREE ways (spec §4.8.3), not two.
    //
    // `rad` is one of the EIGHT AXES of this dimension vector (mirroring Go's
    // `m kg s mol K A cd rad`), so an ANGLE IS NOT DIMENSIONLESS here. That one
    // fact is what makes the naive rule — "a transcendental takes a
    // dimensionless argument" — wrong: it makes `cos(theta)` ILLEGAL for a
    // `theta` declared `"rad"`, which is how trigonometry is actually written.
    // `lib/solar.esm` computes `cos_zenith = sin(phi)*sin(delta) +
    // cos(phi)*cos(delta)*cos(omega)` over `rad`-declared angles, so the naive
    // rule rejects the shipped standard library itself (and with it
    // tests/valid/lib_solar_subsystem_inclusion.esm).
    //
    // The three rules below are exact inverses of each other, which is what
    // makes `acos(cos(theta))` typecheck back to an angle.
    // ----------------------------------------------------------------------

    case 'sin':
    case 'cos':
    case 'tan':
      // CIRCULAR: take an ANGLE (rad) *or* a dimensionless argument — a
      // dimensionless argument is the nondimensionalized-phase spelling
      // (`sin(omega*t)`) and is equally ordinary — and RETURN DIMENSIONLESS.
      // `sin(kg)` is still a provable mismatch.
      for (let i = 0; i < argDims.length; i++) {
        const arg = get(i)
        // Three outcomes, and the middle one is the point of issue #409. An
        // ANGLE is admitted WHATEVER its scale, because `deg` -> `rad` is exact
        // and has no second reading: the flatten pass converts it before
        // anything evaluates it. A PURE NUMBER is admitted. Dimensionless at a
        // scale OTHER than 1 (`percent`) is REFUSED, for the same reason
        // `log(x [ppm])` is — nothing says which reading was meant.
        if (arg !== null && !isAngle(arg)) {
          if (!isDimensionless(arg)) {
            warn(
              `${op}() requires a dimensionless or angle argument, got ${formatDims(arg.dims)}`,
              ERROR_CODES.DIMENSIONAL_MISMATCH,
            )
          } else if (!arg.exact.isOne()) {
            warn(scaledDimensionlessMessage(op, arg.exact), ERROR_CODES.DIMENSIONAL_MISMATCH)
          }
        }
      }
      return finish(dimensionless())

    case 'asin':
    case 'acos':
    case 'atan':
      // INVERSE CIRCULAR: take a DIMENSIONLESS ratio and RETURN AN ANGLE (rad).
      // Returning dimensionless here was the other half of the same bug: it
      // reported `solar_zenith_angle`, declared `"rad"` and computed as
      // `acos(cos_zenith)`, as a mismatch against its own declaration.
      for (let i = 0; i < argDims.length; i++) requirePureNumberArgument(get(i))
      return finish(angle())

    case 'exp':
    case 'log':
    case 'ln':
    case 'log10':
    case 'log2':
    case 'sinh':
    case 'cosh':
    case 'tanh':
    case 'asinh':
    case 'acosh':
    case 'atanh':
    case 'gamma':
    case 'loggamma':
    case 'erf':
    case 'erfc':
      // STRICTLY DIMENSIONLESS argument, dimensionless result. There is no angle
      // reading of `exp`'s or `log`'s argument, and the HYPERBOLIC functions take
      // a hyperbolic angle — a pure number, not a circular `rad`. A dimensional
      // argument is a provable inconsistency (`log(kg)` has no meaning); the
      // shared corpus pins units_invalid_logarithm.esm on exactly this rule.
      for (let i = 0; i < argDims.length; i++) requirePureNumberArgument(get(i))
      return finish(dimensionless())

    case 'atan2': {
      const arity = arityWarning('atan2', 'atan2()', argDims.length)
      if (arity) {
        warn(arity, ERROR_CODES.ANALYSIS)
        return unknown()
      }
      const a = get(0)
      const b = get(1)
      // atan2(y, x) is the two-argument `atan`: its operands need only AGREE
      // (they are a ratio), and like `atan` it RETURNS AN ANGLE.
      if (a !== null && b !== null && !dimsEqual(a.dims, b.dims)) {
        warn(
          `atan2() requires arguments with same dimensions, got ${formatDims(a.dims)} and ${formatDims(b.dims)}`,
          ERROR_CODES.DIMENSIONAL_MISMATCH,
        )
      } else if (a !== null && b !== null && !a.exact.equals(b.exact)) {
        warn(
          `atan2() requires arguments with the same scale, got ${formatUnit(a)} and ${formatUnit(b)}`,
          ERROR_CODES.DIMENSIONAL_MISMATCH,
        )
      }
      return finish(angle())
    }

    case 'sqrt': {
      // sqrt is exactly `^0.5`: it HALVES the dimension. Returning the base
      // unchanged (as the old code did) reported sqrt(m^2) as m^2.
      //
      // An ODD exponent is NOT an error: `sqrt(k)` on a `1/s` rate constant is
      // `1/s^0.5`, the declared unit of an SDE noise intensity. Dimension
      // exponents are rational (see powerUnit), so every sqrt is well-defined.
      const base = get(0)
      if (base === null) return unknown()
      return finish(powerUnit(base, 0.5))
    }

    case 'abs':
    case 'floor':
    case 'ceil':
      return finish(get(0))

    case 'min':
    case 'max': {
      const arity = arityWarning(op, `${op}()`, argDims.length)
      if (arity) {
        warn(arity, ERROR_CODES.ANALYSIS)
        return unknown()
      }
      // `max(x, 0)` / `min(rate, 1e-6)` clamp against a bare literal that
      // carries the operand's implicit unit — literals are neutral here for the
      // same reason they are in `+`/`-`, and `min(1, 2)` is indeterminate.
      // An angle meeting a pure number agrees as in `+` (esm-spec §4.8.3).
      let ref: ParsedUnit | null = null
      for (const other of angleMeetsNumber(argDims)) {
        if (other === null) continue
        if (ref === null) {
          ref = other
          continue
        }
        if (!dimsEqual(ref.dims, other.dims)) {
          warn(
            `${op}() requires all arguments to have same dimensions, got ${formatDims(ref.dims)} and ${formatDims(other.dims)}`,
            ERROR_CODES.DIMENSIONAL_MISMATCH,
          )
        } else if (!ref.exact.equals(other.exact)) {
          warn(
            `${op}() requires all arguments to have the same scale, got ${formatUnit(ref)} and ${formatUnit(other)}`,
            ERROR_CODES.DIMENSIONAL_MISMATCH,
          )
        }
      }
      return finish(ref)
    }

    case 'ifelse': {
      const arity = arityWarning('ifelse', 'ifelse()', argDims.length)
      if (arity) {
        warn(arity, ERROR_CODES.ANALYSIS)
        return unknown()
      }
      // The condition is not part of the result unit and need not be
      // dimensionless (esm-spec §4.8.3). It is still walked above, so a finding
      // inside it — `ifelse(x [m] > z [kg], a, b)` — is still reported. A
      // branch in `rad` against one in `1` agrees (esm-spec §4.8.3).
      const [a, b] = angleMeetsNumber([get(1), get(2)])
      if (a !== null && b !== null && !dimsEqual(a.dims, b.dims)) {
        warn(
          `ifelse() branches must have same dimensions, got ${formatDims(a.dims)} and ${formatDims(b.dims)}`,
          ERROR_CODES.DIMENSIONAL_MISMATCH,
        )
      } else if (a !== null && b !== null && !a.exact.equals(b.exact)) {
        warn(
          `ifelse() branches must have the same scale, got ${formatUnit(a)} and ${formatUnit(b)}`,
          ERROR_CODES.DIMENSIONAL_MISMATCH,
        )
      }
      return finish(a ?? b)
    }

    case '>':
    case '<':
    case '>=':
    case '<=':
    case '==':
    case '!=': {
      const arity = arityWarning(op, op, argDims.length)
      if (arity) {
        warn(arity, ERROR_CODES.ANALYSIS)
        return finish(dimensionless())
      }
      // An angle compared with a pure number agrees as in `+` (esm-spec §4.8.3).
      const [a, b] = angleMeetsNumber([get(0), get(1)])
      if (a !== null && b !== null && !dimsEqual(a.dims, b.dims)) {
        warn(
          `${op} requires arguments with same dimensions, got ${formatDims(a.dims)} and ${formatDims(b.dims)}`,
          ERROR_CODES.DIMENSIONAL_MISMATCH,
        )
      } else if (a !== null && b !== null && !a.exact.equals(b.exact)) {
        warn(
          `${op} requires arguments with the same scale, got ${formatUnit(a)} and ${formatUnit(b)}`,
          ERROR_CODES.DIMENSIONAL_MISMATCH,
        )
      }
      return finish(dimensionless())
    }

    case 'sign':
      // A dimensionless -1/0/+1 whatever the argument's unit (esm-spec
      // §4.8.3): `sign(x [m]) * L [m]` is m, not m^2. The argument is walked
      // above, so a mismatch inside it (`sign(exp(T [K]))`) is still reported.
      return finish(dimensionless())

    case 'and':
    case 'or':
    case 'not':
      // The result is a dimensionless boolean. The operands carry no unit
      // requirement of their own — `and(x [m], z [kg])` is not an error
      // (esm-spec §4.8.3) — but they are walked above, so a mismatch inside one
      // (`not(x [m] > z [kg])`) is still reported.
      return finish(dimensionless())

    case 'Pre':
      return finish(get(0))

    case 'ic':
      // CARRIES its operand's unit (esm-spec §4.8.3): `ic(T [K]) = 288.0` is
      // checked like `T = 288.0`.
      return finish(argDims.length > 0 ? get(0) : null)

    case 'index':
    case 'reshape':
    case 'transpose':
      // A1/A2: the unit of the source array; subscripts and shape operands are
      // walked (above) but are not part of the unit. No operand: undeterminable.
      return finish(argDims.length > 0 ? get(0) : null)

    case 'concat':
      // A3: like n-ary `+` — determinable operands agree in dimension and scale.
      return finish(
        agreeingUnit(argDims, (first, other, scaleOnly) =>
          warn(
            scaleOnly
              ? `Incompatible scales in 'concat': ${formatUnit(first)} vs ${formatUnit(other)}`
              : `Incompatible dimensions in 'concat': ${formatDims(first.dims)} vs ${formatDims(other.dims)}`,
            ERROR_CODES.DIMENSIONAL_MISMATCH,
          ),
        ),
      )

    case 'const': {
      // A `const` that DECLARES its units has that unit (esm-spec §4.8.5);
      // without `units` it is typed like a bare literal of its value
      // (undeterminable under the current rule). An unresolvable string is
      // reported at the containing expression field, not here.
      const declared = (node as { units?: string }).units
      if (declared === undefined) {
        const value = numericConstValue(node)
        return value === null ? unknown() : finish(literalUnit(value, options))
      }
      return finish(tryParseUnit(declared))
    }

    default:
      // Structural / not-dimensionally-modelled ops AND
      // every OPEN-TIER rewrite-target op — `integral` and any user op such as
      // `godunov_hamiltonian`. These ops carry NO dimensional rule
      // (esm-spec §4.2 / §4.8.3 "any other op"): their result dimension is
      // UNDETERMINABLE until a discretization rule lowers them to a `D` stencil,
      // so the honest answer is UNKNOWN and the enclosing check is SKIPPED
      // (§4.8.4). They are resolved by the SAME machinery as any other
      // rewrite-target op — no bespoke coordinate-divided gradient rule, no
      // op-name special case. Inventing a dimension here (the old
      // `dimensionless()` — or the old gradient-over-coordinate divide) asserts
      // a dimension these nodes do not have, which manufactured false mismatches
      // across the valid corpus and, under the hard-error severity policy, false
      // rejections. Go returns `nil, nil` here and skips the check; so do we. No
      // diagnostic is emitted — an unmodelled or unlowered op is not a defect.
      return unknown()
  }
}

/** The declared unit of the coordinate an axis field names, or `null`. */
function axisUnit(unitBindings: Map<string, ParsedUnit>, axis: unknown): ParsedUnit | null {
  if (typeof axis !== 'string') return null
  return unitBindings.get(axis) ?? null
}

/** The prefix of a `definition_unit_mismatch` finding (esm-spec §9.6.12). */
const DEFINITION_UNIT_MISMATCH = ERROR_CODES.DEFINITION_UNIT_MISMATCH

/**
 * Evaluate a definition's unit expression (raw JSON over params, declared
 * names, unit-bearing `const`, `*`, binary `/`, `^` with a numeric exponent).
 * `null` when undeterminable.
 */
function evalUnitExpr(
  x: unknown,
  params: ReadonlySet<string>,
  punit: (p: string) => ParsedUnit | null,
  unitBindings: Map<string, ParsedUnit>,
): ParsedUnit | null {
  if (typeof x === 'string') {
    if (params.has(x)) return punit(x)
    return unitBindings.get(x) ?? null
  }
  if (typeof x === 'number' || isNumericLiteral(x)) return dimensionless()
  if (x === null || typeof x !== 'object' || Array.isArray(x)) return null
  const n = x as Record<string, unknown>
  if (n.op === 'const') {
    return typeof n.units === 'string' ? tryParseUnit(n.units) : dimensionless()
  }
  const args = n.args
  if (!Array.isArray(args)) return null
  if (n.op === '*' || n.op === '/') {
    if (args.length === 0) return null
    const vals = args.map((a) => evalUnitExpr(a, params, punit, unitBindings))
    if (vals.some((v) => v === null)) return null
    if (n.op === '*') return multiplyUnits(vals as ParsedUnit[])
    if (vals.length !== 2) return null
    return divideUnits(vals[0]!, vals[1]!)
  }
  if (n.op === '^' && args.length === 2) {
    const b = evalUnitExpr(args[0], params, punit, unitBindings)
    const e = args[1]
    if (b === null || !(typeof e === 'number' || isNumericLiteral(e))) return null
    const ev = literalValue(e as Expression)
    return ev === null ? null : powerUnit(b, ev)
  }
  return null
}

/**
 * The fixed unit expression of `partial` / `integral` (esm-spec §4.2) a
 * definition of either must agree with, read off its `match` pattern: the
 * pattern's operand over (or times) its axis field.
 */
function fixedUnitExpr(decl: Record<string, unknown>): unknown {
  const m = decl.match
  if (m === null || typeof m !== 'object' || Array.isArray(m)) return undefined
  const mm = m as Record<string, unknown>
  const args = mm.args
  if (!Array.isArray(args) || args.length === 0) return undefined
  if (mm.op === 'partial') {
    if (mm.wrt === undefined || mm.wrt === null) return undefined
    return { op: '/', args: [args[0], mm.wrt] }
  }
  if (mm.op === 'integral') {
    if (mm.var === undefined || mm.var === null) return undefined
    return { op: '*', args: [args[0], mm.var] }
  }
  return undefined
}

/**
 * The unit of an `apply_operator` reference (esm-spec §4.8.3, §9.6.12
 * "Units"): its definition's unit expression when it has one, evaluated from
 * the bindings' units without evaluating the body, else the body's unit for
 * this call's bindings. A disagreement between the body's unit and the unit
 * expression, or with the fixed unit expression of `partial` / `integral`, is
 * `definition_unit_mismatch` — an error when the body's unit is determinable,
 * a warning when it is not. A reference no registry resolves is
 * undeterminable; its bindings are still walked for findings.
 *
 * The body is typed where it stands, never expanded: in the environment of
 * the call, with each parameter bound to the unit of what the call binds to it
 * (an operand's unit; for a structural parameter bound to a name, that name's
 * declared unit). A parameter whose binding has no determinable unit is
 * undeterminable in the body, silently.
 */
function referenceUnit(
  node: ExpressionNode,
  unitBindings: Map<string, ParsedUnit>,
  options: DimensionOptions,
  walk: (part: Expression) => ParsedUnit | null,
  diagnostics: UnitDiagnostic[],
): ParsedUnit | null {
  const n = node as unknown as Record<string, unknown>
  const name = n.name
  const bindings =
    n.bindings !== null && typeof n.bindings === 'object' && !Array.isArray(n.bindings)
      ? (n.bindings as Record<string, unknown>)
      : {}
  const reg = options.registry
  const decl =
    typeof name === 'string' && reg !== undefined && Object.prototype.hasOwnProperty.call(reg, name)
      ? reg[name]
      : undefined
  if (decl === null || typeof decl !== 'object' || Array.isArray(decl)) {
    for (const v of Object.values(bindings)) walk(v as Expression)
    return null
  }
  const d = decl as Record<string, unknown>
  const params = Array.isArray(d.params) ? d.params.map((p) => String(p)) : []
  // Each parameter's unit at this call: the unit of what the call binds to it.
  const bound = new Map<string, ParsedUnit | null>()
  for (const p of params) {
    const b = bindings[p]
    if (b === undefined) bound.set(p, null)
    // A name binding is read, never walked: it may be an axis or index-set name
    // in a structural position, which is not a variable. A name with no
    // declared unit (the implicit `t` included, as in the `D` arm) leaves the
    // parameter undeterminable.
    else if (typeof b === 'string') bound.set(p, unitBindings.get(b) ?? null)
    else bound.set(p, walk(b as Expression))
  }
  const punit = (p: string): ParsedUnit | null => bound.get(p) ?? null
  // The body's unit for this call, in the call's environment with the
  // parameters bound (they shadow any outer name of the same spelling).
  const bodyEnv = new Map(unitBindings)
  const opaque = new Set<string>(options.opaque ?? [])
  for (const p of params) {
    const u = bound.get(p) ?? null
    if (u === null) {
      bodyEnv.delete(p)
      opaque.add(p)
    } else {
      bodyEnv.set(p, u)
      opaque.delete(p)
    }
  }
  const bodyResult = checkDimensions(d.body as Expression, bodyEnv, { ...options, opaque })
  diagnostics.push(...bodyResult.diagnostics)
  const bodyU = bodyResult.dimensions
  const uexpr = d.units
  const fixed = fixedUnitExpr(d)
  if (uexpr === undefined && fixed === undefined) return bodyU
  const pset = new Set(params)
  const declared = uexpr === undefined ? null : evalUnitExpr(uexpr, pset, punit, unitBindings)
  const fixedU = fixed === undefined ? null : evalUnitExpr(fixed, pset, punit, unitBindings)
  const defines = String(d.defines ?? name)
  const checks: [string, ParsedUnit | null][] = [
    ['its unit expression', declared],
    [`the fixed unit expression of '${defines}'`, fixedU],
  ]
  for (const [what, want] of checks) {
    if (want === null) continue
    if (bodyU === null) {
      diagnostics.push({
        message:
          `${DEFINITION_UNIT_MISMATCH}: the body of definition '${String(name)}' has an ` +
          `undeterminable unit, so it cannot be checked against ${what} ` +
          `('${formatUnit(want)}') (esm-spec §9.6.12)`,
        code: DEFINITION_UNIT_MISMATCH,
        severity: 'warning',
      })
    } else if (!sameUnit(bodyU, want)) {
      diagnostics.push({
        message:
          `${DEFINITION_UNIT_MISMATCH}: the body of definition '${String(name)}' has unit ` +
          `'${formatUnit(bodyU)}', but ${what} gives '${formatUnit(want)}' (esm-spec §9.6.12)`,
        code: DEFINITION_UNIT_MISMATCH,
      })
    }
  }
  // A unit expression must itself agree with the fixed one of partial/integral.
  if (declared !== null && fixedU !== null && !sameUnit(declared, fixedU)) {
    diagnostics.push({
      message:
        `${DEFINITION_UNIT_MISMATCH}: the unit expression of definition '${String(name)}' ` +
        `gives '${formatUnit(declared)}', but the fixed unit expression of '${defines}' gives ` +
        `'${formatUnit(fixedU)}' (esm-spec §4.2)`,
      code: DEFINITION_UNIT_MISMATCH,
    })
  }
  if (uexpr !== undefined) return declared
  return fixed === undefined ? bodyU : (fixedU ?? bodyU)
}

/**
 * Register a unit binding under its bare short name (`name`). The bare key is
 * FIRST-WINS — an earlier component's short name is never overwritten by a later
 * collision, matching the legacy resolution order where the first-declared short
 * name shadows later ones. The scoped key (`Scope.name`) is not bound here: it
 * comes from {@link topLevelScopedUnits}, so a component-relative path of the
 * same spelling can shadow it. No-op when `units` is absent.
 *
 * When `units` is present but UNPARSEABLE, the declaration names no real unit,
 * which is a defect in the FILE: an `unparseable_unit` finding is recorded (a
 * HARD ERROR — see {@link UnitWarning.code}). The variable is additionally left
 * UNBOUND, so its dimension stays UNKNOWN rather than being forced to
 * dimensionless; `checkDimensions` then treats the name as an unknown variable
 * and skips comparisons against it, so the one real defect is reported once
 * instead of cascading into a shower of invented mismatches.
 */
function addBinding(
  bindings: Map<string, ParsedUnit>,
  name: string,
  units: string | undefined,
  warnings: UnitWarning[],
  pointer: string,
): void {
  if (!units) return
  const parsed = tryParseUnit(units)
  if (parsed === null) {
    warnings.push({
      message: `Unit string '${units}' is not a recognised unit`,
      code: ERROR_CODES.UNPARSEABLE_UNIT,
      // A JSON Pointer, because `validate()` promotes this finding to a
      // structural error and uses `location` verbatim as its `path`. It points
      // at the VARIABLE (`/models/M/variables/v`), which is where the shared
      // corpus pins `unit_parse_error`.
      location: pointer,
      variable: name,
      units,
    })
    return
  }
  if (!bindings.has(name)) bindings.set(name, parsed)
}

/**
 * Run a single dimensional check `run`, funnel its structured sub-diagnostics
 * into `warnings` (tagged with `location` and their EXPLICIT codes), and emit
 * its dimensional-mismatch warning when `run` found one. Any thrown error
 * surfaces as one `analysis` warning prefixed with `errorContext`. The equation
 * and observed-variable passes share this; they differ only in what `run`
 * compares.
 *
 * `run` is responsible for producing a `mismatch` ONLY when both sides are
 * determinate — indeterminacy is modelled in the dimension itself
 * (`UnitResult.dimensions === null`), so this no longer sniffs the diagnostic
 * PROSE for "Unknown variable" to decide whether to suppress a mismatch.
 */
function checkAndReport(
  warnings: UnitWarning[],
  location: string,
  errorContext: string,
  run: () => { diagnostics: UnitDiagnostic[]; mismatch: UnitWarning | null },
): void {
  try {
    const { diagnostics, mismatch } = run()
    if (mismatch) {
      warnings.push(mismatch)
    }
    for (const d of diagnostics) {
      warnings.push(
        d.severity === undefined
          ? { message: d.message, code: d.code, location }
          : { message: d.message, code: d.code, severity: d.severity, location },
      )
    }
  } catch (error) {
    warnings.push({
      message: `${errorContext}: ${error instanceof Error ? error.message : String(error)}`,
      code: ERROR_CODES.ANALYSIS,
      location,
    })
  }
}

/**
 * Emit an `unparseable_unit` finding for every model variable whose declared
 * `units` string names no real unit.
 *
 * This is what remains of the old `buildCoordinateBindings` after the bespoke
 * gradient-units rule was removed. Open-tier rewrite-target ops (`integral`, user
 * ops) carry NO dimensional rule (esm-spec §4.2 / §4.8.3
 * "any other op"), so there is no coordinate → units table for the checker to
 * build any more — a spatial derivative's dimension is UNDETERMINABLE until it is
 * lowered, and the checker simply reports UNKNOWN and skips (§4.8.4).
 *
 * Its one still-needed STRUCTURAL purpose survives: because the top-level binding
 * pass ({@link addBinding}) walks only top-level `file.models` /
 * `file.reaction_systems`, this per-COMPONENT pass — reached for every visited
 * component INCLUDING inline subsystems (`forEachComponent(recurse:true)`) — is
 * the only place an inline subsystem variable's unparseable declaration is
 * caught. For a top-level model both passes raise the finding at the same JSON
 * Pointer and {@link dedupeUnparseable} collapses the pair to one defect / one
 * error. An unparseable unit is a defect in the FILE (a HARD ERROR — see
 * {@link UnitWarning.code}). Parameters live in `variables` (type `parameter`)
 * so they are covered by the same loop.
 */
function reportUnparseableVariableUnits(
  model: Model,
  warnings: UnitWarning[],
  location: string,
): void {
  for (const [name, variable] of Object.entries(model.variables ?? {})) {
    if (!variable.units) continue
    if (tryParseUnit(variable.units) !== null) continue
    warnings.push({
      message: `Unit string '${variable.units}' is not a recognised unit`,
      code: ERROR_CODES.UNPARSEABLE_UNIT,
      location: `${location}/variables/${pointerToken(name)}`,
      variable: name,
      units: variable.units,
    })
  }
}

/**
 * The shared bare-name binding environment {@link validateUnits} types every
 * component against: top-level models' variables + reaction systems'
 * species/parameters, bare first-wins. An unparseable declaration is reported
 * into `warnings` and left unbound (see {@link addBinding}).
 */
function sharedUnitBindings(file: EsmFile, warnings: UnitWarning[]): Map<string, ParsedUnit> {
  const unitBindings = new Map<string, ParsedUnit>()
  if (file.models) {
    for (const [modelName, model] of Object.entries(file.models)) {
      if ('variables' in model && model.variables) {
        const location = `/models/${pointerToken(modelName)}`
        for (const [varName, variable] of Object.entries(model.variables)) {
          addBinding(
            unitBindings,
            varName,
            variable.units,
            warnings,
            `${location}/variables/${pointerToken(varName)}`,
          )
        }
      }
    }
  }
  if (file.reaction_systems) {
    for (const [systemName, system] of Object.entries(file.reaction_systems)) {
      if ('species' in system && system.species) {
        for (const [speciesName, species] of Object.entries(system.species)) {
          addBinding(
            unitBindings,
            speciesName,
            species.units,
            warnings,
            `/reaction_systems/${systemName}/species/${speciesName}`,
          )
        }
      }
      if ('parameters' in system && system.parameters) {
        for (const [paramName, param] of Object.entries(system.parameters)) {
          addBinding(
            unitBindings,
            paramName,
            param.units,
            warnings,
            `/reaction_systems/${systemName}/parameters/${paramName}`,
          )
        }
      }
    }
  }

  return unitBindings
}

/**
 * Validate dimensional consistency of equations in an ESM file.
 *
 * SCOPE: every real inline component — each top-level model / reaction system
 * AND their inline `subsystems` (walked via `forEachComponent(..., {recurse:
 * true})`; reference-stub and data-loader subsystems are opaque leaves and are
 * skipped). For each, `forEachEquation` covers a model's dynamic `equations`
 * and a reaction system's `constraint_equations`; models additionally have
 * their `observed` variable expressions checked.
 *
 * BINDINGS: the shared top-level environment (top-level models' variables +
 * reaction systems' species/parameters, bare first-wins) is used
 * for EVERY component, including subsystems. Subsystem-local declarations are
 * deliberately NOT added, so a name defined only inside a subsystem stays an
 * "Unknown variable" and keeps the mismatch-suppression in `checkAndReport`.
 * This is the conservative scope required to broaden coverage without
 * introducing cross-language divergence: binding a subsystem's own variables
 * would un-suppress equation-level mismatches for nondimensionalized subsystem
 * ODEs (e.g. `D(u,t) = k*u` with a dimensionless `u`), which the other bindings
 * — none of which run a full per-equation dimensional check — never flag. A
 * top-level reaction system's `constraint_equations` still resolve fully,
 * because that system's species/parameters ARE in the shared environment.
 *
 * OPEN-TIER OPS: `integral` and any user op are ordinary open-tier rewrite-target ops with NO dimensional rule
 * (esm-spec §4.2 / §4.8.3 "any other op"): their dimension is UNDETERMINABLE
 * until a discretization rule lowers them to a `D` stencil, so `checkDimensions`
 * reports UNKNOWN and skips the enclosing check (§4.8.4). There is no coordinate
 * table and no op-name special case — the checker never divides an operand by a
 * coordinate's units. Unparseable variable-unit DECLARATIONS are still a defect;
 * {@link reportUnparseableVariableUnits} flags them per component (the only pass
 * that sees inline-subsystem variables).
 */
export function validateUnits(file: EsmFile): UnitWarning[] {
  const warnings: UnitWarning[] = []

  // Shared binding environment: top-level models' variables + reaction systems'
  // species/parameters, bare first-wins (scoped keys are added per component by
  // `withScopedReferenceUnits`). This is the ONLY bare-name
  // environment — subsystem-local declarations are never added (see the
  // docstring's BINDINGS note), so a subsystem-only name stays unbound and its
  // equation-level mismatch is suppressed.
  const unitBindings = sharedUnitBindings(file, warnings)

  // Reaction-rate / stoichiometry dimensional check lives in validate.ts
  // (`validateReactionRateUnits`) so it can emit a structured
  // `unit_inconsistency` error with typed details instead of a prose warning.

  // `Scope.member` paths into every top-level component, built once per document.
  const scopedTopLevel = topLevelScopedUnits(file)

  forEachComponent(
    file,
    (visit) => {
      if (visit.isReference) return
      const { scopedName, component } = visit
      const location = componentPointer(visit.kind, scopedName)
      // esm 2.4.0 (esm-spec §4.8.3, §9.6.12 "Units"): an `apply_operator`
      // reference is typed by its definition — its unit expression, else its
      // body for the call's bindings — so the checks below read a model
      // equation's REFERENCE-PRESERVING right-hand side (captured before the
      // load expands references) against the enclosing top-level component's
      // registry. Never an expansion: the reference is typed where it stands.
      const registry = componentRegistry(file, visit.kind, scopedName)
      const options: DimensionOptions = registry === undefined ? {} : { registry }
      const refRhs = (index: number): Expression | undefined =>
        visit.kind === 'models'
          ? (file.authoredTemplateRhs?.[`${location}/equations/${index}`] as Expression | undefined)
          : undefined
      // A model's equations live under `equations`; a reaction system's under
      // `constraint_equations` (the two component types are disjoint, and
      // `forEachEquation` walks whichever is present).
      const equationsKey = visit.kind === 'models' ? 'equations' : 'constraint_equations'

      // Components share `unitBindings`, but a BARE name inside this component's
      // equations means THIS component's declaration (see
      // {@link bindingsForComponent}); subsystem-local names stay unbound (see
      // the docstring's BINDINGS note), preserving the legacy
      // mismatch-suppression.
      // A scoped reference — into a subsystem or a top-level component, mounted
      // by `{ref}` or written inline — has the units its target declares
      // (esm-spec §4.8.4, EarthSciAST#414); leaving it unbound skipped every
      // check across a mount edge.
      const bindings = withScopedReferenceUnits(
        bindingsForComponent(unitBindings, scopedName, component),
        file,
        component,
        scopedTopLevel,
      )

      // Flag any unparseable variable-unit declarations in this component. For
      // an INLINE SUBSYSTEM this is the only pass that sees them — the top-level
      // binding loop above walks only top-level components — and
      // `dedupeUnparseable` collapses the top-level overlap with `addBinding`.
      if ('variables' in component) {
        reportUnparseableVariableUnits(component, warnings, location)
      }

      forEachEquation(component, (equation, index) => {
        // Report AT THE EQUATION, not at the enclosing component: the shared
        // corpus pins `unit_inconsistency` at
        // `/models/<M>/equations/<i>` (tests/invalid/expected_errors.json).
        const eqLocation = `${location}/${equationsKey}/${index}`
        // A declared `const` unit string that does not resolve is a defect at the
        // containing expression field (esm-spec §4.8.5 item 2).
        for (const [field, side] of [
          ['lhs', equation.lhs],
          ['rhs', equation.rhs],
        ] as const) {
          for (const units of unresolvableConstUnits(side)) {
            warnings.push({
              message: `Unit string '${units}' is not a recognised unit`,
              code: ERROR_CODES.UNPARSEABLE_UNIT,
              location: `${eqLocation}/${field}`,
              units,
            })
          }
        }
        const rhs = refRhs(index)
        const checked = rhs === undefined ? equation : { ...equation, rhs }
        checkAndReport(warnings, eqLocation, 'Error checking equation dimensions', () => {
          const { diagnostics, mismatch } = checkEquationUnits(checked, bindings, options)
          return {
            diagnostics,
            mismatch:
              mismatch === null
                ? null
                : {
                    message: mismatch,
                    code: ERROR_CODES.DIMENSIONAL_MISMATCH,
                    location: eqLocation,
                    // Rendered only when a mismatch is reported: stringifying a
                    // template-expanded equation re-expands its shared DAG.
                    equation: `${JSON.stringify(checked.lhs)} = ${JSON.stringify(checked.rhs)}`,
                  },
          }
        })
      })

      if ('variables' in component && component.variables) {
        // An observed unknown's defining expression comes from the model's
        // equations (esm-spec §6.3.1), not from a field on the variable. The
        // finding is still reported against the VARIABLE's pointer: the defect
        // is a disagreement between the declared units and what the definition
        // evaluates to, and the declaration is what a reader must fix.
        // `observedDefinitions` reads `variables` + `equations`; a component
        // with neither yields an empty map, so no shape test is needed.
        const model = component as Model
        const observedDefs = observedDefinitions(
          Array.isArray(model.equations) &&
            model.equations.some((_eq, i) => refRhs(i) !== undefined)
            ? {
                ...model,
                equations: model.equations.map((eq, i) => {
                  const rhs = refRhs(i)
                  return rhs === undefined ? eq : { ...eq, rhs }
                }),
              }
            : model,
        )
        for (const [varName, variable] of Object.entries(component.variables)) {
          const observedExpr = observedDefs.get(varName)
          if (observedExpr !== undefined) {
            const expression = observedExpr
            const varLocation = `${location}/variables/${varName}`
            checkAndReport(
              warnings,
              varLocation,
              'Error checking observed variable dimensions',
              () => {
                const exprResult = checkDimensions(expression, bindings, options)
                const diagnostics = [...exprResult.diagnostics]
                // Declared units are parsed fallibly. An unparseable declaration
                // leaves the target dimension UNKNOWN, so the mismatch
                // comparison below is SKIPPED rather than forcing the declared
                // side to dimensionless (which would manufacture a second,
                // invented mismatch against the expression on top of the real
                // defect).
                //
                // The defect itself is NOT reported here. An observed variable is
                // a `variables` entry, so its declaration has already been read —
                // and its `unparseable_unit` finding already raised, at the
                // precise `/variables/<v>/units` pointer — by `addBinding` and
                // `reportUnparseableVariableUnits`. Raising it a third time here (at the
                // coarser `/variables/<v>` pointer, which the dedupe cannot match
                // against the other two) would turn one bad declaration into
                // multiple structural errors.
                const varDims: ParsedUnit | null = variable.units
                  ? tryParseUnit(variable.units)
                  : dimensionless()
                const exprDims = exprResult.dimensions
                // An angle against a pure number loses its `rad` axis and keeps
                // its scale (esm-spec §4.8.3).
                const [exprCompared, varCompared] = angleMeetsNumber([exprDims, varDims])
                const mismatch: UnitWarning | null =
                  varDims !== null &&
                  exprDims !== null &&
                  !sameUnit(exprCompared as ParsedUnit, varCompared as ParsedUnit)
                    ? {
                        message: `Dimensional mismatch in observed variable ${qualifiedName(varLocation, varName)}: declared as ${formatUnit(varDims)}, expression evaluates to ${formatUnit(exprDims)}`,
                        code: ERROR_CODES.DIMENSIONAL_MISMATCH,
                        location: varLocation,
                      }
                    : null
                return { diagnostics, mismatch }
              },
            )
          }
        }
      }
    },
    { recurse: true },
  )

  return dedupeDefinitionUnits(dedupeUnparseable(warnings))
}

/**
 * The operators registry a component's references resolve against: the
 * enclosing TOP-LEVEL component's (a subsystem's references were hoisted into
 * it, esm-spec §9.6.4 rule 1), from the load's `componentTemplates` sidecar.
 */
function componentRegistry(
  file: EsmFile,
  kind: string,
  scopedName: string,
): Record<string, unknown> | undefined {
  const top = scopedName.split('.')[0] ?? scopedName
  const reg = file.componentTemplates?.[`${kind}.${top}`]
  return reg !== null && typeof reg === 'object' && !Array.isArray(reg)
    ? (reg as Record<string, unknown>)
    : undefined
}

/**
 * One `definition_unit_mismatch` finding per site and message: a reference
 * typed by two checks of one site (an observed equation is checked as an
 * equation and as its variable's definition) reports it once.
 */
function dedupeDefinitionUnits(warnings: UnitWarning[]): UnitWarning[] {
  const seen = new Set<string>()
  return warnings.filter((w) => {
    if (w.code !== ERROR_CODES.DEFINITION_UNIT_MISMATCH) return true
    const key = `${w.severity ?? ''}\u0000${w.message}`
    if (seen.has(key)) return false
    seen.add(key)
    return true
  })
}

/** Declared unit strings of a component's own members: a model's `variables`,
 * a reaction system's `species` and `parameters`. A member that declares no
 * `units` maps to `null` — it still names that member, so its scoped name
 * resolves to it (dimension unknown) rather than to anything else. */
function componentMemberUnits(component: unknown): Array<[string, string | null]> {
  const out: Array<[string, string | null]> = []
  const c = component as Record<string, unknown>
  for (const key of ['variables', 'species', 'parameters']) {
    const table = c[key]
    if (table === null || typeof table !== 'object' || Array.isArray(table)) continue
    for (const [name, decl] of Object.entries(table as Record<string, { units?: unknown }>)) {
      const units = decl?.units
      out.push([name, typeof units === 'string' && units ? units : null])
    }
  }
  return out
}

/** The resolved (non-`{ref}`) subsystems of a component. */
function resolvedSubsystems(component: unknown): Array<[string, unknown]> {
  const subs = (component as { subsystems?: Record<string, unknown> }).subsystems
  if (!subs || typeof subs !== 'object') return []
  return Object.entries(subs).filter(
    ([, sub]) =>
      sub !== null &&
      typeof sub === 'object' &&
      !isReferenceStub(sub as Parameters<typeof isReferenceStub>[0]),
  )
}

/** Register `<prefix>.<member>` for every member of `component` and,
 * recursively, of every resolved subsystem it carries. */
function collectScopedUnits(
  prefix: string,
  component: unknown,
  out: Map<string, string | null>,
): void {
  for (const [name, units] of componentMemberUnits(component)) out.set(`${prefix}.${name}`, units)
  for (const [subName, sub] of resolvedSubsystems(component)) {
    collectScopedUnits(`${prefix}.${subName}`, sub, out)
  }
}

/** `<System>.<member>` for every top-level model and reaction system,
 * recursively through their resolved subsystems. */
function topLevelScopedUnitStrings(file: EsmFile | undefined): Map<string, string | null> {
  const out = new Map<string, string | null>()
  if (!file) return out
  for (const table of [file.models, file.reaction_systems]) {
    for (const [name, entry] of Object.entries((table ?? {}) as Record<string, unknown>)) {
      if (entry === null || typeof entry !== 'object') continue
      if (isReferenceStub(entry as Parameters<typeof isReferenceStub>[0])) continue
      collectScopedUnits(name, entry, out)
    }
  }
  return out
}

/** `<sub>.<member>` relative to `component`'s own resolved subsystems. */
function relativeScopedUnitStrings(component: unknown): Map<string, string | null> {
  const out = new Map<string, string | null>()
  for (const [subName, sub] of resolvedSubsystems(component)) {
    collectScopedUnits(subName, sub, out)
  }
  return out
}

/**
 * The document-wide part of the scoped-reference environment: every
 * `<System>.<member>` path (see {@link scopedReferenceUnits}), parsed. `null`
 * marks a member with no or an unparseable unit — the name is taken, its
 * dimension unknown. It depends only on the document, so a validation pass
 * builds it once and hands it to every {@link withScopedReferenceUnits} call.
 */
export function topLevelScopedUnits(file: EsmFile | undefined): Map<string, ParsedUnit | null> {
  const out = new Map<string, ParsedUnit | null>()
  for (const [name, units] of topLevelScopedUnitStrings(file)) {
    out.set(name, units === null ? null : tryParseUnit(units))
  }
  return out
}

/**
 * Scoped name -> declared unit string, for every scoped reference an expression
 * in `component` can make (esm-spec §4.8.4, §4.9.2; EarthSciAST#414); `null`
 * for a member that declares no units.
 *
 * A mounted component is, after resolution, the same as one written inline
 * (§4.7 "Resolution timing"), so a variable reached across a `{ref}` mount edge
 * — a `subsystems.<k>` mount or a top-level `models.<k>` mount — carries the
 * units its declaration states. Two kinds of path are covered: (a)
 * `<System>.<member>` naming a top-level model or reaction system, recursively
 * through its subsystems; (b) `<sub>.<member>` relative to `component`'s own
 * subsystems, recursively, which wins over (a) on a collision — even when the
 * relative member declares no units. An unresolved `{ref}` subsystem
 * contributes nothing. Mirrors Python's `scoped_reference_units`.
 */
export function scopedReferenceUnits(
  file: EsmFile | undefined,
  component: unknown,
): Map<string, string | null> {
  const out = topLevelScopedUnitStrings(file)
  for (const [name, units] of relativeScopedUnitStrings(component)) out.set(name, units)
  return out
}

/**
 * `bindings` extended with every scoped reference of `component` (see
 * {@link scopedReferenceUnits}). A name `bindings` already binds is never
 * overwritten. A component-relative path takes precedence over the top-level
 * path of the same spelling; a path whose unit is missing or does not parse
 * stays unbound (dimension unknown — an unparseable unit is reported at its own
 * declaration). `topLevel` is {@link topLevelScopedUnits}`(file)`; pass it in to
 * build it once per document.
 */
export function withScopedReferenceUnits(
  bindings: Map<string, ParsedUnit>,
  file: EsmFile | undefined,
  component: unknown,
  topLevel: Map<string, ParsedUnit | null> = topLevelScopedUnits(file),
): Map<string, ParsedUnit> {
  const relative = relativeScopedUnitStrings(component)
  if (relative.size === 0 && topLevel.size === 0) return bindings
  const view = new Map(bindings)
  for (const [name, units] of relative) {
    if (view.has(name)) continue
    const parsed = units === null ? null : tryParseUnit(units)
    if (parsed !== null) view.set(name, parsed)
  }
  for (const [name, parsed] of topLevel) {
    if (view.has(name) || relative.has(name)) continue
    if (parsed !== null) view.set(name, parsed)
  }
  return view
}

/**
 * Collapse duplicate `unparseable_unit` findings.
 *
 * ONE unparseable declaration is ONE defect, but two passes can see it: the
 * top-level binding pass ({@link addBinding}) and the per-component pass
 * ({@link reportUnparseableVariableUnits}) both read `model.variables`. Both are
 * needed — the binding pass alone misses inline subsystems, the per-component
 * pass alone misses reaction-system species — so they overlap on top-level model
 * variables and raise the finding at the same JSON Pointer. Since `validate()`
 * now promotes this code to a structural error, an un-collapsed pair would
 * surface as two identical errors for one defect.
 *
 * Only `unparseable_unit` is deduped, and the key is the LOCATION alone - the
 * `/.../variables/<v>` pointer, which names the one declaration at fault. Other
 * codes are left alone - the same dimensional mismatch can be independently
 * provable at more than one site, and each of those is a real report.
 */
function dedupeUnparseable(warnings: UnitWarning[]): UnitWarning[] {
  const seen = new Set<string>()
  return warnings.filter((w) => {
    if (w.code !== 'unparseable_unit') return true
    const key = w.location ?? w.message
    if (seen.has(key)) return false
    seen.add(key)
    return true
  })
}

/**
 * The binding view used to check ONE top-level component: the shared
 * environment, with every BARE name this component declares rebound to THIS
 * component's own units.
 *
 * The shared table publishes each declaration, first-writer-wins, under its bare
 * name (`B`). That is a single flat namespace across the whole file, so when two models
 * both declare `B`, one model's units silently answered for the other's. That is
 * not a hypothetical: in `tests/valid/units_dimensional_analysis.esm`,
 * `ElectromagneticFields.B` reached the table first, so `ChemicalKinetics`' rate
 * equation `D(C) = k_bimolecular * A * B` resolved `B` to the OTHER model's `B`
 * and was reported as a dimensional mismatch — a false positive with no defect
 * anywhere in the file.
 *
 * A bare name inside a component's equations means that component's own
 * declaration. Rebinding is done per component rather than by removing the bare
 * keys, because a bare name that this component does NOT declare must still
 * resolve against the shared table (that is how a subsystem sees its parent's
 * variables, and how cross-model references keep working).
 *
 * SUBSYSTEMS are deliberately left on the shared table untouched — see the
 * BINDINGS note on {@link validateUnits}. Binding a subsystem's own declarations
 * would un-suppress mismatches the other bindings never flag, which is a
 * separate (and cross-language) decision from fixing the collision above.
 */
function bindingsForComponent(
  shared: Map<string, ParsedUnit>,
  scopedName: string,
  component: unknown,
): Map<string, ParsedUnit> {
  // A dotted scopedName is an inline subsystem.
  if (scopedName.includes('.')) return shared
  return withOwnDeclarations(shared, component)
}

/**
 * `shared` with every bare name `component` declares (a model's `variables`, a
 * reaction system's `species` and `parameters`) rebound to its own units; an
 * unparseable declaration leaves the name unbound. Returns `shared` itself
 * when the component declares no units.
 */
function withOwnDeclarations(
  shared: Map<string, ParsedUnit>,
  component: unknown,
): Map<string, ParsedUnit> {
  const own = new Map<string, string>()
  const collect = (table: Record<string, { units?: string }> | undefined): void => {
    for (const [name, decl] of Object.entries(table ?? {})) {
      if (decl?.units) own.set(name, decl.units)
    }
  }
  const c = component as {
    variables?: Record<string, { units?: string }>
    species?: Record<string, { units?: string }>
    parameters?: Record<string, { units?: string }>
  }
  collect(c.variables)
  collect(c.species)
  collect(c.parameters)
  if (own.size === 0) return shared

  const view = new Map(shared)
  for (const [name, units] of own) {
    const parsed = tryParseUnit(units)
    // An unparseable declaration leaves the name UNBOUND for this component —
    // and must also SHADOW any same-named binding another component published,
    // or the collision returns by the back door.
    if (parsed === null) view.delete(name)
    else view.set(name, parsed)
  }
  return view
}

/**
 * JSON Pointer for a component, from the dotted `scopedName` that
 * `forEachComponent` composes. `('models', 'A')` → `/models/A`;
 * `('models', 'A.B')` (an inline subsystem) → `/models/A/subsystems/B`. Unit
 * warnings carry this as their `location`, and `validate()` uses it verbatim as
 * the structural error's `path`, so the emitted path is the same JSON Pointer
 * the shared corpus pins.
 */
function componentPointer(kind: string, scopedName: string): string {
  return `/${kind}/${scopedName.split('.').map(pointerToken).join('/subsystems/')}`
}

/**
 * True when `lhs` is a derivative whose independent variable carries no declared
 * units — the case where {@link derivativeTimeMismatch} applies instead of the
 * plain LHS-vs-RHS comparison.
 */
function derivativeOfUndeclaredTime(
  lhs: Expression,
  unitBindings: Map<string, ParsedUnit>,
): boolean {
  if (typeof lhs !== 'object' || lhs === null || isNumericLiteral(lhs)) return false
  const node = lhs as ExpressionNode
  if (node.op !== 'D' || !node.args || node.args.length !== 1) return false
  return !unitBindings.has(node.wrt || 't')
}

/**
 * The derivative rule for an equation `D(x, wrt=t) = rhs` whose independent
 * variable `t` is NOT declared, and whose dimension is therefore unknown.
 *
 * `checkDimensions` leaves such a derivative indeterminate rather than assuming
 * seconds (see the `D` arm), which is what stops a nondimensionalized model
 * from being falsely rejected. But indeterminate is not the same as
 * unconstrained: `t` is the independent TIME variable, so whatever unit the
 * author has in mind, its dimension is a pure power of time. Consistency
 * therefore requires
 *
 *     [x] / [t] = [rhs]   ⟹   [t] = [x] / [rhs]
 *
 * to be satisfiable with `[t] = s^k` for some k — i.e. `[x]/[rhs]` must have NO
 * non-time component. When it does, no choice of time unit can reconcile the
 * two sides and the equation is provably inconsistent.
 *
 * This is what keeps `tests/invalid/units_incompatible_assignment.esm` (a
 * `m/s` state assigned a `kg` expression, with `t` undeclared) rejected, while
 * accepting `D(u) = F_in` with `u` and `F_in` both dimensionless (ratio `s^0`).
 *
 * Returns the offending message, or `null` when there is nothing to prove.
 */
function derivativeTimeMismatch(
  lhsStateDims: ParsedUnit | null,
  rhsDims: ParsedUnit | null,
): string | null {
  if (lhsStateDims === null || rhsDims === null) return null
  const ratio = divideUnits(lhsStateDims, rhsDims)
  for (const [key, value] of Object.entries(ratio.dims)) {
    if (key === 's') continue
    if (value) {
      return (
        `Dimensional mismatch in derivative equation: no time unit can reconcile ` +
        `d(${formatDims(lhsStateDims.dims)})/dt with ${formatDims(rhsDims.dims)} ` +
        `(their ratio ${formatDims(ratio.dims)} is not a power of time)`
      )
    }
  }
  return null
}

function multiplyUnits(units: ParsedUnit[]): ParsedUnit {
  const result: ParsedUnit = { dims: {}, scale: 1, exact: ExactScale.one() }
  for (const u of units) {
    for (const [k, v] of Object.entries(u.dims)) {
      if (v == null) continue
      const key = k as keyof CanonicalDims
      result.dims[key] = (result.dims[key] ?? 0) + v
    }
    result.scale *= u.scale
    result.exact = result.exact.multiply(u.exact)
  }
  pruneZeros(result.dims)
  return result
}

function divideUnits(a: ParsedUnit, b: ParsedUnit): ParsedUnit {
  const result: ParsedUnit = { dims: { ...a.dims }, scale: a.scale, exact: a.exact }
  for (const [k, v] of Object.entries(b.dims)) {
    if (v == null) continue
    const key = k as keyof CanonicalDims
    result.dims[key] = (result.dims[key] ?? 0) - v
  }
  result.scale /= b.scale
  result.exact = result.exact.divide(b.exact)
  pruneZeros(result.dims)
  return result
}

function pruneZeros(dims: CanonicalDims): void {
  for (const key of Object.keys(dims) as (keyof CanonicalDims)[]) {
    if (dims[key] === 0) delete dims[key]
  }
}

export function isDimensionless(unit: ParsedUnit): boolean {
  for (const v of Object.values(unit.dims)) {
    if (v != null && v !== 0) return false
  }
  return true
}

/**
 * Is this dimension a pure ANGLE — `rad` (or `deg`, which parses to it) and
 * nothing else?
 *
 * The dimension vector carries `rad` as an axis (mirroring Go's
 * `m kg s mol K A cd rad`), so an angle is NOT dimensionless here even though SI
 * calls the radian a dimensionless derived unit. The circular functions accept
 * such an operand: `sin(theta)` with `theta` in radians is trigonometry, not a
 * dimensional error.
 */
function isAngle(unit: ParsedUnit): boolean {
  const { rad, ...rest } = unit.dims
  // The exponent must be exactly 1. `sr` is `rad^2` and is NOT a plane angle:
  // the argument is now CONVERTED to radians (issue #409), and no conversion
  // turns a solid angle into a plane one — multiplying by `scale` where
  // `scale^2` was meant would be silently wrong.
  if (rad !== 1) return false
  for (const v of Object.values(rest)) {
    if (v != null && v !== 0) return false
  }
  return true
}

/**
 * Is this a PURE ANGLE — a nonzero power of the `rad` axis and nothing else
 * (`rad`, `deg`, `sr`, `1/rad`)? Unlike {@link isAngle} the power is free: this
 * is the test of esm-spec §4.8.3 "An angle meets a pure number".
 */
function isPureAngle(unit: ParsedUnit): boolean {
  const { rad, ...rest } = unit.dims
  if (rad == null || rad === 0) return false
  for (const v of Object.values(rest)) {
    if (v != null && v !== 0) return false
  }
  return true
}

/**
 * A pure angle with its `rad` axis removed and its exact scale KEPT: `rad`
 * becomes a pure number at scale 1, `deg` one at scale π/180 (esm-spec §4.8.3
 * "An angle meets a pure number").
 */
function angleAsNumber(unit: ParsedUnit): ParsedUnit {
  return { dims: {}, scale: unit.scale, exact: unit.exact }
}

/**
 * The operands to compare where angles and pure numbers meet at an agreement
 * position (`+` `-` `min` `max`, the `ifelse` branches, a comparison) or at an
 * equation's two sides: when at least one determinable operand is a pure angle
 * and at least one is a pure number (dimensionless at any scale), every pure
 * angle loses its `rad` axis (esm-spec §4.8.3). Anything else is returned
 * unchanged — two angles, `m*rad` against `m`, and the operands of `atan2`,
 * `concat` and `makearray` keep the strict rule.
 *
 * The rule never makes two angles agree with EACH OTHER: when the pure angles
 * present differ in power (`rad` beside `sr`), nothing is stripped, so
 * `θ [rad] + ω [sr] + n [1]` still reports `rad` against `sr`. Angles of one
 * power at different scales (`rad` beside `deg`) are stripped, since the kept
 * scales still disagree.
 */
function angleMeetsNumber(units: ReadonlyArray<ParsedUnit | null>): Array<ParsedUnit | null> {
  const known = units.filter((u): u is ParsedUnit => u !== null)
  const angles = known.filter(isPureAngle)
  if (angles.length === 0 || !known.some(isDimensionless)) return [...units]
  if (angles.some((a) => !dimsEqual(a.dims, angles[0].dims))) return [...units]
  return units.map((u) => (u !== null && isPureAngle(u) ? angleAsNumber(u) : u))
}

/**
 * The refusal for a pure angle at a scale other than 1 (`deg`) where an op
 * requires a pure number: the angle axis is removed, the scale is kept
 * (esm-spec §4.8.3 "An angle meets a pure number").
 */
function scaledAngleMessage(op: string, exact: ExactScale): string {
  return (
    `Argument to '${op}' must be dimensionless at scale 1, but is an angle at scale ${exact}; ` +
    `where an angle meets a pure number its scale is kept (esm-spec §4.8.3), so convert it ` +
    `to rad first`
  )
}

/**
 * Is this a PURE NUMBER — dimensionless AND at exact scale 1?
 *
 * This is what esm-spec §4.8.3's "the argument MUST be dimensionless" means for
 * a strict transcendental (issue #409): `ppm` and `percent` are dimensionless
 * too, and `log(x [ppm])` has two defensible readings — the log of the ppm
 * NUMBER, or the log of the mole fraction — that differ by `ln(1e-6) =
 * 13.8155…`. Dimension alone cannot tell them apart, so the checker refuses
 * rather than picking one.
 */
function isPureNumber(unit: ParsedUnit): boolean {
  return isDimensionless(unit) && unit.exact.isOne()
}

/**
 * The registry spellings of the dimensionless-but-SCALED units, most common
 * first, used to NAME a scale in a diagnostic (`… (ppm); divide by 1 ppm …`).
 *
 * A fixed, ORDERED table rather than a reverse sweep of the registry: the
 * registry is a record, so a sweep would pick `ppmv` or `ppm` depending on key
 * order and the five bindings would print different messages for the same
 * document. The same table, in the same order, is in every binding.
 */
const SCALED_DIMENSIONLESS_SPELLINGS: ReadonlyArray<readonly [string, number]> = [
  ['percent', -2],
  ['ppm', -6],
  ['ppb', -9],
  ['ppt', -12],
]

/** The canonical registry spelling of a dimensionless unit at `exact`, or null. */
function scaledDimensionlessSpelling(exact: ExactScale): string | null {
  for (const [name, k] of SCALED_DIMENSIONLESS_SPELLINGS) {
    if (ExactScale.pow10(k).equals(exact)) return name
  }
  return null
}

/**
 * The §4.8.3 refusal for a dimensionless-but-SCALED argument to an op that
 * requires a pure number.
 *
 * It names the REPAIR, not only the refusal: the author states the reading by
 * dividing by a quantity carrying the scale, which costs one node and records
 * the decision in the document. Normalizing silently instead would change the
 * numbers of every document that already passes a `percent` or a `ppm` into
 * `exp`/`log`. The same sentence is in every binding.
 */
export function scaledDimensionlessMessage(op: string, exact: ExactScale): string {
  const name = scaledDimensionlessSpelling(exact)
  if (name !== null) {
    return (
      `Argument to '${op}' must be dimensionless at scale 1, but is dimensionless ` +
      `at scale ${exact} (${name}); divide by 1 ${name}, or by the scale you mean, ` +
      `to state which reading is intended`
    )
  }
  return (
    `Argument to '${op}' must be dimensionless at scale 1, but is dimensionless ` +
    `at scale ${exact}; divide by a quantity carrying that scale to state which ` +
    `reading is intended`
  )
}

/**
 * The factor that brings a quantity in `unit` to RADIANS, when `unit` is a plane
 * angle at a scale other than 1 (esm-spec §4.8.3, issue #409).
 *
 * `null` for anything else — a pure number, a `rad`, a dimensional unit — so a
 * document that declares no scaled angle is rewritten not at all.
 */
export function angleNormalizationFactor(unit: ParsedUnit): number | null {
  if (!isAngle(unit) || unit.exact.isOne()) return null
  return unit.scale
}

/**
 * Whether two units agree in dimension AND exact scale — what `+`, `-`,
 * comparisons and the two sides of an equation require (esm-spec §4.8.3).
 */
function sameUnit(a: ParsedUnit, b: ParsedUnit): boolean {
  return dimsEqual(a.dims, b.dims) && a.exact.equals(b.exact)
}

/** {@link formatDims}, followed by the exact scale when it is not 1. */
function formatUnit(u: ParsedUnit): string {
  return u.exact.isOne() ? formatDims(u.dims) : `${formatDims(u.dims)} (scale ${u.exact})`
}

/**
 * Every declared `const` unit string in `expr` that does not resolve against the
 * registry (esm-spec §4.8.5 item 2), in walk order.
 */
function unresolvableConstUnits(expr: unknown): string[] {
  const out: string[] = []
  const walk = (node: unknown): void => {
    if (Array.isArray(node)) {
      for (const child of node) walk(child)
    } else if (node !== null && typeof node === 'object') {
      const obj = node as Record<string, unknown>
      if (obj.op === 'const' && typeof obj.units === 'string' && tryParseUnit(obj.units) === null) {
        out.push(obj.units)
      }
      for (const child of Object.values(obj)) walk(child)
    }
  }
  walk(expr)
  return out
}

export function dimsEqual(a: CanonicalDims, b: CanonicalDims): boolean {
  const keys = new Set([...Object.keys(a), ...Object.keys(b)])
  for (const key of keys) {
    const av = (a as Record<string, number | undefined>)[key] ?? 0
    const bv = (b as Record<string, number | undefined>)[key] ?? 0
    if (av !== bv) return false
  }
  return true
}

function formatDims(dims: CanonicalDims): string {
  const parts: string[] = []
  for (const [key, value] of Object.entries(dims)) {
    if (!value) continue
    if (value === 1) parts.push(key)
    else if (value === -1) parts.push(`/${key}`)
    else if (value > 0) parts.push(`${key}^${value}`)
    else parts.push(`/${key}^${-value}`)
  }
  return parts.length > 0 ? parts.join('·') : 'dimensionless'
}

/**
 * The value of a bare numeric literal, a `const` without `units`, or a unary
 * `+`/`-` of one (nested to any depth); `null` for anything else.
 */
function bareLiteralValue(expr: unknown): number | null {
  if (typeof expr === 'number') return expr
  if (isNumericLiteral(expr as Expression)) return (expr as { value: number }).value
  if (typeof expr !== 'object' || expr === null) return null
  const node = expr as ExpressionNode
  if (node.op === 'const' && (node as { units?: string }).units === undefined) {
    return numericConstValue(node)
  }
  if ((node.op === '+' || node.op === '-') && (node.args ?? []).length === 1) {
    const inner = bareLiteralValue(node.args[0])
    if (inner === null) return null
    return node.op === '-' ? -inner : inner
  }
  return null
}

/**
 * The distinct nonzero bare literals of `exprs`, in walk order — what the
 * dimensionless-literal warning names.
 */
function nonzeroLiterals(exprs: unknown[]): string[] {
  const out: string[] = []
  const walk = (node: unknown): void => {
    const value = bareLiteralValue(node)
    if (value !== null) {
      if (value !== 0) {
        const text = String(value)
        if (!out.includes(text)) out.push(text)
      }
      return
    }
    if (typeof node !== 'object' || node === null) return
    const n = node as ExpressionNode
    for (const child of n.args ?? []) walk(child)
    if (n.expr !== undefined && n.expr !== null) walk(n.expr)
    if (n.filter !== undefined && n.filter !== null) walk(n.filter)
    for (const child of (n.values ?? []) as unknown[]) walk(child)
  }
  for (const expr of exprs) walk(expr)
  return out
}

/**
 * The dimensional check of ONE equation, as {@link validateUnits} runs it: the
 * diagnostics from typing both sides, and the side-by-side mismatch message
 * (or `null`). When the lhs is `D(x)` with respect to an undeclared independent
 * variable the derivative is indeterminate, so the plain comparison cannot see
 * it and the weaker but still provable time-ratio rule
 * ({@link derivativeTimeMismatch}) replaces it. Otherwise only two DETERMINATE
 * sides can prove a mismatch; an indeterminate side is skipped, never
 * defaulted to dimensionless. `options` selects the literal rule; the
 * dimensionless-literal warning pass is the only caller that changes it.
 */
function checkEquationUnits(
  equation: Equation,
  bindings: Map<string, ParsedUnit>,
  options: DimensionOptions = {},
): { diagnostics: UnitDiagnostic[]; mismatch: string | null } {
  const lhsResult = checkDimensions(equation.lhs, bindings, options)
  const rhsResult = checkDimensions(inLeftHandFrame(equation.lhs, equation.rhs), bindings, options)
  const diagnostics = [...lhsResult.diagnostics, ...rhsResult.diagnostics]
  const lhs = lhsResult.dimensions
  const rhs = rhsResult.dimensions
  if (derivativeOfUndeclaredTime(equation.lhs, bindings)) {
    const state = checkDimensions((equation.lhs as ExpressionNode).args[0], bindings, options)
    const message = derivativeTimeMismatch(state.dimensions, rhs)
    if (message !== null) return { diagnostics, mismatch: message }
  }
  // An angle equated with a pure number loses its `rad` axis and keeps its
  // scale (esm-spec §4.8.3); the message names the units as declared.
  const [lhsCompared, rhsCompared] = angleMeetsNumber([lhs, rhs])
  const mismatch =
    lhs !== null && rhs !== null && !sameUnit(lhsCompared as ParsedUnit, rhsCompared as ParsedUnit)
      ? `Dimensional mismatch in equation: LHS has ${formatUnit(lhs)}, RHS has ${formatUnit(rhs)}`
      : null
  return { diagnostics, mismatch }
}

/**
 * The binding environment a reaction system's rates are typed against: its own
 * species and parameters. An unparseable declaration leaves the symbol UNBOUND
 * (dimension unknown) rather than bound to a fabricated dimensionless value, so
 * `checkDimensions` reports it as indeterminate and skips comparisons with it.
 */
export function reactionSystemUnitBindings(
  reactionSystem: ReactionSystem,
): Map<string, ParsedUnit> {
  const bindings = new Map<string, ParsedUnit>()
  const bind = (table: Record<string, { units?: string } | null> | undefined): void => {
    for (const [name, decl] of Object.entries(table ?? {})) {
      if (!decl?.units) continue
      const parsed = tryParseUnit(decl.units)
      if (parsed !== null) bindings.set(name, parsed)
    }
  }
  bind(reactionSystem.species)
  bind(reactionSystem.parameters)
  return bindings
}

/**
 * A site's verdict under one rule: the first provable mismatch its check
 * reports, or `null` when the site passes or is skipped. A check that throws
 * proves nothing.
 */
function siteVerdict(
  check: () => { diagnostics: UnitDiagnostic[]; mismatch: string | null },
): string | null {
  try {
    const { diagnostics, mismatch } = check()
    return diagnostics.find((d) => d.code === ERROR_CODES.DIMENSIONAL_MISMATCH)?.message ?? mismatch
  } catch {
    return null
  }
}

/**
 * The esm-spec §4.8.6 warnings: one `units_dimensionless_literal_mismatch`
 * per check site whose verdict is a provable mismatch when nonzero bare
 * numeric literals are dimensionless at scale 1, but not under the current
 * neutral-literal rule. In document order.
 *
 * The sites are every model's `equations` and `initialization_equations` and
 * every reaction system's `constraint_equations` and reaction rates, in the
 * top-level components and in their inline subsystems at any depth (a `{ref}`
 * mount counts once resolved; an unresolved one is skipped). Each site is
 * judged by the check the validator runs on it ({@link checkEquationUnits},
 * or `checkDimensions` over a rate), with only the literal rule changed.
 *
 * Both rules type a site in the §4.8.6 environment: the component's own
 * declarations over the shared top-level environment, plus scoped references;
 * a rate against its system's own species and parameters, as
 * `validateReactionRateUnits` does. A site the current rule fails there carries
 * no warning. Nor does one {@link validateUnits} already reports: it types an
 * inline subsystem's equations with its own declarations left unbound (see
 * BINDINGS there), so for those sites the validator's own verdict is checked
 * too. The warnings never make a document invalid.
 */
export function dimensionlessLiteralWarnings(file: EsmFile): UnitWarning[] {
  const out: UnitWarning[] = []
  const current: DimensionOptions = { dimensionlessLiterals: false }
  const candidate: DimensionOptions = { dimensionlessLiterals: true }
  const scopedTopLevel = topLevelScopedUnits(file)
  // Unparseable declarations are reported by `validateUnits`; here they only
  // stay unbound.
  const shared = sharedUnitBindings(file, [])
  const scoped = (bindings: Map<string, ParsedUnit>, component: unknown) =>
    withScopedReferenceUnits(bindings, file, component, scopedTopLevel)

  type Check = (
    bindings: Map<string, ParsedUnit>,
    options: DimensionOptions,
  ) => { diagnostics: UnitDiagnostic[]; mismatch: string | null }

  /**
   * Judge one site and record the warning when only the dimensionless-literal
   * rule fails it. `env` is the §4.8.6 environment; `validatorEnv` the one
   * the validator types the site in, or `null` when the validator does not
   * check the site.
   */
  const site = (
    pointer: string,
    exprs: unknown[],
    check: Check,
    env: Map<string, ParsedUnit>,
    validatorEnv: Map<string, ParsedUnit> | null,
  ) => {
    const literals = nonzeroLiterals(exprs)
    // With no nonzero literal the two rules type the site identically.
    if (literals.length === 0) return
    const found = siteVerdict(() => check(env, candidate))
    if (found === null) return
    if (siteVerdict(() => check(env, current)) !== null) return
    if (
      validatorEnv !== null &&
      validatorEnv !== env &&
      siteVerdict(() => check(validatorEnv, current)) !== null
    ) {
      return
    }
    out.push({
      message:
        `${pointer}: with bare numeric literals read as dimensionless (esm-spec §4.8.6), ` +
        `${found}; bare literal(s): ${literals.join(', ')}. This becomes an error in a future ` +
        `version of EarthSciAST; a literal that carries a unit is written const(value, units "...") ` +
        `(esm-spec §4.8.5)`,
      code: ERROR_CODES.UNITS_DIMENSIONLESS_LITERAL_MISMATCH,
      location: pointer,
    })
  }

  const equations = (
    pointer: string,
    list: unknown,
    env: Map<string, ParsedUnit>,
    validatorEnv: Map<string, ParsedUnit> | null,
  ) => {
    if (!Array.isArray(list)) return
    ;(list as Array<Equation | null | undefined>).forEach((equation, i) => {
      if (!equation) return
      site(
        `${pointer}/${i}`,
        [equation.lhs, equation.rhs],
        (bindings, options) => checkEquationUnits(equation, bindings, options),
        env,
        validatorEnv,
      )
    })
  }

  // `scopedName` is dotted below the top level, as `forEachComponent` composes
  // it, so `bindingsForComponent` gives the validator's environment.
  const walkSubsystems = (
    pointer: string,
    scopedName: string,
    component: unknown,
    walk: (pointer: string, scopedName: string, sub: unknown) => void,
  ) => {
    const subs = (component as { subsystems?: Record<string, unknown> }).subsystems
    for (const [name, sub] of Object.entries(subs ?? {})) {
      if (sub === null || typeof sub !== 'object' || 'ref' in sub) continue
      walk(`${pointer}/subsystems/${pointerToken(name)}`, `${scopedName}.${name}`, sub)
    }
  }

  // The §4.8.6 environment and the validator's; the same map at the top level.
  const environments = (scopedName: string, component: unknown) => {
    const env = scoped(withOwnDeclarations(shared, component), component)
    const validatorEnv = scopedName.includes('.')
      ? scoped(bindingsForComponent(shared, scopedName, component), component)
      : env
    return { env, validatorEnv }
  }

  const walkModel = (pointer: string, scopedName: string, model: unknown): void => {
    const { env, validatorEnv } = environments(scopedName, model)
    const m = model as { equations?: unknown; initialization_equations?: unknown }
    equations(`${pointer}/equations`, m.equations, env, validatorEnv)
    // The validator does not type initialization equations.
    equations(`${pointer}/initialization_equations`, m.initialization_equations, env, null)
    walkSubsystems(pointer, scopedName, model, walkModel)
  }

  const walkReactionSystem = (pointer: string, scopedName: string, system: unknown): void => {
    const { env, validatorEnv } = environments(scopedName, system)
    const rs = system as ReactionSystem
    equations(`${pointer}/constraint_equations`, rs.constraint_equations, env, validatorEnv)
    const rateEnv = scoped(reactionSystemUnitBindings(rs), system)
    ;(rs.reactions ?? []).forEach((reaction, i) => {
      const rate = reaction?.rate
      if (rate === undefined || rate === null) return
      site(
        `${pointer}/reactions/${i}`,
        [rate],
        (bindings, options) => ({
          diagnostics: checkDimensions(rate, bindings, options).diagnostics,
          mismatch: null,
        }),
        rateEnv,
        rateEnv,
      )
    })
    walkSubsystems(pointer, scopedName, system, walkReactionSystem)
  }

  for (const [name, model] of Object.entries(file.models ?? {})) {
    if (isReferenceStub(model)) continue
    walkModel(`/models/${pointerToken(name)}`, name, model)
  }
  for (const [name, system] of Object.entries(file.reaction_systems ?? {})) {
    if (isReferenceStub(system)) continue
    walkReactionSystem(`/reaction_systems/${pointerToken(name)}`, name, system)
  }
  return out
}
