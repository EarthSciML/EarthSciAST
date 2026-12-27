/**
 * Well-foundedness of a causal self-reference (recurrence) along one index axis
 * — esm-spec §4.3.1.1, CONFORMANCE_SPEC §5.19.
 *
 * The construct: an equation defining an array-shaped unknown `V` whose RHS
 * `faq` body reads `index(V, k - c)` — the array being defined, strictly
 * earlier along ONE of the aggregate's own output axes. There is no new op and
 * no new schema field; the recurrence, its axis and its lag are all read off the
 * document, which is why recognition is STRUCTURAL and lives here.
 *
 * This module is the STATIC half of the construct, and the half every binding
 * implements whether or not it evaluates anything (CONFORMANCE_SPEC §5.19.5,
 * rejection parity). This binding evaluates no array numerics at all, so the
 * static half is the whole of its duty — and it cuts both ways: rejecting a
 * LEGAL recurrence is the same defect as admitting an illegal one, which is why
 * `tests/valid/recurrence_causal_self_reference.esm` is a required positive
 * control and why `CadenceSeeder.leaf` hands the self-edge `V -> V` to these
 * rules instead of calling it a cycle.
 *
 * It decides two things about such an equation:
 *
 *   - whether the read is WELL FOUNDED — affine in its frame symbol with
 *     coefficient 1, offset on exactly one axis, and not provably
 *     same-cell-or-later (`recurrence_not_wellfounded`);
 *   - whether the construct CARRYING the read can be sequenced cell by cell
 *     (`recurrence_unsupported_form`).
 *
 * **The proof obligation splits in two, and only one half is mandatory**
 * (esm-spec §4.3.1.1 *Admitted lag*, normative). The COEFFICIENT of the frame
 * symbol must be provably 1: without it the read names no position relative to
 * the cell being written, and which axis the recurrence folds along — and in
 * which direction — is undecidable. The SIGN of the lag need not be provable at
 * all, and a checker MUST NOT reject a lag merely because it could not bound it:
 * a self-read resolves only against cells the sweep has already published, so an
 * ill-founded read cannot return a number — it faults (§4.3.1.1 point 5 is
 * fail-closed, never the §4.3.3 zero ghost).
 *
 * That asymmetry is what keeps this validator and an evaluator from disagreeing,
 * and it runs in a specific direction. A validator sees `ranges` BEFORE they are
 * resolved against the `index_sets` registry, so it necessarily proves strictly
 * less than an evaluator does; a validator that treated "unproven" as "illegal"
 * would reject documents its own evaluator accepts, which is the one divergence
 * between the two that is never defensible. So an unprovable lag is admitted on
 * the same footing as a straddling one — see
 * `tests/fixtures/recurrence/08_recurrence_parameter_valued_lag.esm`, whose lag
 * is a PARAMETER that nothing static can bound, and
 * `04_recurrence_banded_lag_fold.esm`, whose `lag = a` straddles zero and whose
 * `a = 0` cell is excluded by a guard in the body rather than by arithmetic.
 *
 * **Why this module sits at core level rather than under `validate/`.** Its
 * analysis has a second consumer: `CadenceSeeder.leaf` needs
 * {@link isRecurrenceCandidate} to decide whether a self-edge `V -> V` is an
 * ordering these rules govern or a genuine self-dependency to be reported as a
 * cycle. `validate/` already imports `cadence.js`, so leaving the analysis there
 * would put a cycle between the two directories. The validator entry point
 * {@link validateRecurrenceEquations} still belongs to `validate()` and is
 * called from its orchestrator.
 *
 * Mirrors the reference validator `check_recurrence_equation` in
 * `pkg/earthsci-ast-rs/src/structural.rs` decision for decision: the two must
 * agree on which documents are legal, or "exact agreement" in the §5.2
 * Validation row is not true.
 */

import { isExprNode } from './expression.js'
import { qualifiedName } from './json-pointer.js'
import { numericValue } from './numeric-literal.js'
import { canonicalize } from './canonicalize.js'
import { deepEqual } from './operator-definitions.js'
import { integerLiteral, shiftedIndex } from './region-cover.js'
import { rangeSetName } from './shape-cover.js'
import { ERROR_CODES } from './errors.js'
import type { Model, ExpressionNode, EsmFile, IndexSet } from './types.js'
import type { Expr } from './expression.js'
import type { StructuralError } from './validate/types.js'
import { observedDefinitions } from './classification.js'
import { unboundReferences } from './validate/expr-utils.js'

/** Inclusive integer bounds `[lo, hi]` of an index symbol or an affine term. */
type Bounds = [number, number]

/**
 * Bounds of an index symbol, resolved from the ranges available to the
 * VALIDATOR — unlike an evaluator, which sees ranges already resolved against
 * the index-set registry.
 *
 * A dense literal interval, an `interval` set's `1..size`, or a `categorical`
 * set's `1..len(members)`. Any other form is UNKNOWN, and an unknown symbol
 * makes a lag unprovable rather than illegal (see the module note on the split
 * proof obligation): a `ragged` or `derived` set has no static extent, and a
 * `{ from, of }` inner set's extent depends on its parent index.
 */
function symbolBounds(range: unknown, esmFile: EsmFile | undefined): Bounds | undefined {
  if (Array.isArray(range)) {
    // `[start, stop]` (unit step) or `[start, step, stop]`. Metaparameter
    // expressions in these slots are folded to integers at load (§9.7.6), so
    // anything still non-integral here is not statically resolvable.
    const lo = numericValue(range[0])
    const hi = numericValue(range[range.length - 1])
    if (lo === undefined || hi === undefined) return undefined
    if (!Number.isInteger(lo) || !Number.isInteger(hi)) return undefined
    return [lo, hi]
  }
  if (range && typeof range === 'object' && 'from' in range) {
    const ref = range as { from?: unknown; of?: unknown }
    // A ragged / dependent inner set enumerates per parent, so it has no single
    // static extent to bound a lag with.
    if (ref.of !== undefined) return undefined
    if (typeof ref.from !== 'string') return undefined
    const set: IndexSet | undefined = esmFile?.index_sets?.[ref.from]
    if (set === undefined) return undefined
    // `interval` by declared size, `categorical` by member count. Both are
    // 1-origin dense ranges at evaluation, and an evaluator resolves BOTH before
    // it builds a rule — so omitting `categorical` here would make the validator
    // prove less than the evaluator and reject a document the evaluator accepts.
    if (set.kind === 'interval') {
      const size = numericValue(set.size)
      return size !== undefined && Number.isInteger(size) ? [1, size] : undefined
    }
    if (set.kind === 'categorical') {
      return Array.isArray(set.members) ? [1, set.members.length] : undefined
    }
    // `derived` / `ragged`: no static extent.
    return undefined
  }
  return undefined
}

/**
 * Why `range` cannot be the range of a recurrence axis (a unit-step ascending
 * interval that starts at 1, esm-spec §4.3.1.1), or `undefined`. What the
 * document leaves open is not judged: a name no index set declares, or a bound
 * or step that is not an integer yet.
 */
function axisRangeDefect(range: unknown, esmFile: EsmFile | undefined): string | undefined {
  if (Array.isArray(range)) {
    const step = range.length === 3 ? numericValue(range[1]) : undefined
    if (step !== undefined && step !== 1) return `has step ${step}, not 1`
  } else if (range && typeof range === 'object' && 'from' in range) {
    const ref = range as { from?: unknown; of?: unknown }
    const set = typeof ref.from === 'string' ? esmFile?.index_sets?.[ref.from] : undefined
    if (set === undefined) return undefined
    if (set.kind === 'ragged' || (Array.isArray(ref.of) && ref.of.length > 0)) {
      return 'has a ragged range, whose length depends on another index'
    }
    if (set.kind === 'derived') return 'has a derived range, whose members come from data'
  }
  const start = symbolBounds(range, esmFile)?.[0]
  return start !== undefined && start !== 1 ? `starts at ${start}, not 1` : undefined
}

/** Every statically resolvable symbol bound a `faq`'s `ranges` declares. */
function rangeBounds(node: ExpressionNode, esmFile: EsmFile | undefined): Array<[string, Bounds]> {
  const out: Array<[string, Bounds]> = []
  for (const [sym, range] of Object.entries(node.ranges ?? {})) {
    const bounds = symbolBounds(range, esmFile)
    if (bounds !== undefined) out.push([sym, bounds])
  }
  return out
}

/**
 * The affine form of an index expression with respect to the frame symbol
 * `sym`: the coefficient of `sym`, plus the bounds of the symbol-free part.
 *
 * `konst` is OPTIONAL, and that is the whole point of the type. The two halves
 * carry different proof obligations (see the module note): `coef` must be
 * provable, so a shape whose coefficient cannot be determined makes the whole
 * result `undefined`; `konst` need not be, so an unbounded constant part is
 * represented as a known coefficient with `konst: undefined` — a lag of unknown
 * SIGN — rather than as a failure.
 */
interface Affine {
  coef: number
  /** Bounds of the symbol-free part; `undefined` when they cannot be proved. */
  konst?: Bounds
}

/**
 * The affine form of an index argument in the frame symbol `sym`, by the
 * coefficient walk of esm-spec §4.3.1.1: the argument is put in its canonical
 * form first (RFC §5.4; an argument the canonicalizer refuses is not affine),
 * and the walk then reads that form. `undefined` means not affine.
 *
 * The coefficient is the half every binding must decide identically. The
 * constant part may be proved less tightly here than in an evaluator, which
 * resolves ranges this pass cannot see: proving less admits more, and an
 * admitted-but-ill-founded read faults at evaluation instead of returning a
 * number.
 */
function affineInSym(e: Expr, sym: string, env: ReadonlyMap<string, Bounds>): Affine | undefined {
  let canonical: Expr
  try {
    canonical = canonicalize(e)
  } catch {
    return undefined
  }
  const walked = walkAffine(canonical, sym, env)
  if (walked === undefined) return undefined
  return {
    coef: Number(walked.coef),
    konst: walked.konst && [Number(walked.konst[0]), Number(walked.konst[1])],
  }
}

/**
 * The walk itself, in exact `bigint` arithmetic so that the signed 64-bit range
 * the spec bounds every partial sum and product by is checked exactly rather
 * than through doubles.
 */
interface ExactAffine {
  coef: bigint
  konst?: [bigint, bigint]
}

const I64_MIN = -(1n << 63n)
const I64_MAX = (1n << 63n) - 1n
const inI64 = (v: bigint): boolean => v >= I64_MIN && v <= I64_MAX

/** `a`, or `undefined` when its coefficient or a bound leaves the signed 64-bit range. */
function checkedAffine(a: ExactAffine): ExactAffine | undefined {
  if (!inI64(a.coef)) return undefined
  if (a.konst !== undefined && !(inI64(a.konst[0]) && inI64(a.konst[1]))) return undefined
  return a
}

function walkAffine(
  e: Expr,
  sym: string,
  env: ReadonlyMap<string, Bounds>,
): ExactAffine | undefined {
  if (typeof e === 'string') {
    if (e === sym) return { coef: 1n, konst: [0n, 0n] }
    // Any other NAME contributes no coefficient. An index symbol in scope also
    // contributes its range (`y - a` with `a` ranged); a parameter, or a symbol
    // whose range this pass cannot resolve, leaves the constant part UNKNOWN:
    // still affine, the lag's sign unproven rather than illegal (fixture 08).
    const b = env.get(e)
    if (b === undefined) return { coef: 0n }
    return checkedAffine({ coef: 0n, konst: [BigInt(b[0]), BigInt(b[1])] })
  }
  const literal = numericValue(e)
  if (literal !== undefined) {
    // A non-integral or infinite literal cannot name an index position.
    if (!Number.isFinite(literal) || !Number.isInteger(literal)) return undefined
    const n = BigInt(literal)
    return checkedAffine({ coef: 0n, konst: [n, n] })
  }
  if (!isExprNode(e)) return undefined
  const args = e.args ?? []
  if (args.length === 0) return undefined
  const parts: ExactAffine[] = []
  for (const a of args) {
    const w = walkAffine(a, sym, env)
    if (w === undefined) return undefined
    parts.push(w)
  }
  switch (e.op) {
    case '+':
      return parts
        .slice(1)
        .reduce<ExactAffine | undefined>(
          (acc, b) => acc && checkedAffine(addAffine(acc, b, 1n)),
          parts[0],
        )
    case '-':
      if (parts.length === 1) return checkedAffine(scaleAffine(parts[0], -1n))
      return parts
        .slice(1)
        .reduce<ExactAffine | undefined>(
          (acc, b) => acc && checkedAffine(addAffine(acc, b, -1n)),
          parts[0],
        )
    case '*': {
      // Every factor but at most one must be PINNED (coefficient 0, one value);
      // the remaining factor, or the literal 1, is scaled by their product.
      // Scaling by an interval or an unknown would leave the coefficient
      // unprovable, which is the half that may not be guessed at.
      let scale = 1n
      let other: ExactAffine | undefined
      for (const p of parts) {
        if (p.coef === 0n && p.konst !== undefined && p.konst[0] === p.konst[1]) {
          scale *= p.konst[0]
          if (!inI64(scale)) return undefined
        } else if (other === undefined) {
          other = p
        } else {
          return undefined
        }
      }
      return checkedAffine(scaleAffine(other ?? { coef: 0n, konst: [1n, 1n] }, scale))
    }
    default:
      return undefined
  }
}

/** `a + sign·b`, coefficients and bounds alike; bounds are known only when both are. */
function addAffine(a: ExactAffine, b: ExactAffine, sign: 1n | -1n): ExactAffine {
  const coef = a.coef + sign * b.coef
  if (a.konst === undefined || b.konst === undefined) return { coef }
  return sign === 1n
    ? { coef, konst: [a.konst[0] + b.konst[0], a.konst[1] + b.konst[1]] }
    : { coef, konst: [a.konst[0] - b.konst[1], a.konst[1] - b.konst[0]] }
}

function scaleAffine(a: ExactAffine, k: bigint): ExactAffine {
  if (a.konst === undefined) return { coef: a.coef * k }
  const [p, q] = [a.konst[0] * k, a.konst[1] * k]
  return { coef: a.coef * k, konst: p <= q ? [p, q] : [q, p] }
}

/**
 * Ops whose operands are consumed WHOLE. A self-read underneath one of these
 * names a cell of an array that must exist in full before the op can run, so no
 * cell-by-cell sweep can supply it — `recurrence_unsupported_form` rather than
 * `recurrence_not_wellfounded`, because the read itself may be perfectly causal
 * and it is the CARRIER that cannot be sequenced.
 *
 * `apply_operator` is deliberately NOT here. Its operands ride the
 * `bindings` field, which this walk does not visit (and must not start visiting
 * unilaterally — five bindings mirror this field set and §5.19.5 is exact
 * agreement), so listing it was a rule that barely reached what it named. It is
 * also unreachable in practice: a template application surviving into an
 * evaluation position is already an `unlowered_operator` error (esm-spec
 * §9.6.4). So this list names only the ops that legitimately reach evaluation
 * and consume an operand whole.
 */
const OPS_BLOCKING_CELL_RESTRICTION: ReadonlySet<string> = new Set([
  'reshape',
  'transpose',
  'concat',
  'broadcast',
])

/**
 * One self-read the structural walk found: its index arguments, the symbol
 * bounds in scope where it was found, and whether it was reached only through a
 * construct that cannot be restricted to one cell.
 */
interface SelfRead {
  args: Expr[]
  env: Map<string, Bounds>
  unsequenceable: boolean
  /** The variable read: the defined one, or (esm-spec §4.3.1.2) a group peer. */
  target: string
}

/**
 * The nodes one scope of index symbols has met, outside and inside a construct that
 * cannot be restricted to one cell. A node met again there reads the same cells.
 */
type ScopeNodes = readonly [Set<ExpressionNode>, Set<ExpressionNode>]

/**
 * Collect every `index(var, ...)` read in an expression, tracking the index
 * symbols in scope and whether the read sits under an unsequenceable carrier.
 * Also latches `bare`: a read of `var` as a plain leaf, NOT through `index`.
 *
 * The child fields are enumerated HERE rather than delegated to the package's
 * shared `forEachChild`, for two reasons that both matter.
 *
 * First, the two child slots this walk must treat differently are not
 * distinguishable through that walker: `args[0]` of a self-read is the variable
 * NAME rather than an operand (counting it would latch `bare` on every legal
 * recurrence), and a `makearray` `values` entry is a REGION VALUE that must
 * block sequencing — but `forEachChild` reports `axes` / `bindings` entries
 * under the map's OWN key, so a field-name test cannot tell a region value from
 * a template binding.
 *
 * Second, and decisively: this walk visits exactly what the reference validator
 * visits — `args`, `expr`, `filter`, `key`, `lower`, `upper`, `values` — and NOT
 * `axes` / `bindings`, even though those are expression positions in the
 * canonical `EXPRESSION_CHILD_KEYS` set. Rejection parity is EXACT agreement
 * (§5.19.5): seeing a self-read the reference validator does not see would make
 * this binding reject a document the others accept, which §5.19.5 forbids in the
 * same breath as the converse. That gap is real — `apply_operator`
 * is on the blocking list above, yet its operands ride `bindings` rather than
 * `args`, so the blocking rule barely reaches it — and it should be closed in
 * every binding at once rather than unilaterally here.
 */
function collectSelfReads(
  e: Expr,
  names: ReadonlySet<string>,
  esmFile: EsmFile | undefined,
  env: Array<[string, Bounds]>,
  blocked: boolean,
  out: SelfRead[],
  state: { bare: boolean },
  seen: ScopeNodes = [new Set(), new Set()],
): void {
  if (!isExprNode(e)) {
    if (typeof e === 'string' && names.has(e)) state.bare = true
    return
  }
  const visited = seen[blocked ? 1 : 0]
  if (visited.has(e)) return
  visited.add(e)

  // A `faq` binds its `ranges` symbols over its own body; an inner
  // binding shadows an outer one of the same name, which the ordered array plus
  // insertion-ordered snapshot below reproduces.
  const pushed = e.op === 'faq' ? rangeBounds(e, esmFile) : []
  env.push(...pushed)
  const inScope: ScopeNodes = pushed.length === 0 ? seen : [new Set(), new Set()]

  const head = (e.args ?? [])[0]
  const isSelfIndex = e.op === 'index' && typeof head === 'string' && names.has(head)
  if (isSelfIndex) {
    out.push({
      args: (e.args ?? []).slice(1),
      env: new Map(env),
      unsequenceable: blocked,
      target: head as string,
    })
  }

  const blockedChildren = blocked || OPS_BLOCKING_CELL_RESTRICTION.has(e.op)
  const recurse = (child: Expr | undefined, childBlocked: boolean): void => {
    if (child === undefined) return
    collectSelfReads(child, names, esmFile, env, childBlocked, out, state, inScope)
  }

  // `args[0]` of a self-read names the variable; every other arg is an operand.
  const args = e.args ?? []
  for (let i = isSelfIndex ? 1 : 0; i < args.length; i++) recurse(args[i], blockedChildren)
  for (const side of [e.expr, e.filter, e.key, e.lower, e.upper]) {
    recurse(side as Expr | undefined, blockedChildren)
  }
  // A `makearray` REGION VALUE is evaluated once for the whole region, so a
  // self-read inside one cannot be sequenced however the regions are ordered:
  // §4.3.2's region order fixes which write WINS, not which cell is evaluated
  // when (esm-spec §4.3.1.1).
  for (const value of e.values ?? []) recurse(value as Expr, true)

  env.length -= pushed.length
}

/** What an equation defines: the variable, its left-hand side and that side's frame. */
interface RecurrenceTarget {
  varName: string
  lhs: Expr
  frame?: (string | 1)[]
  frameRanges?: unknown
}

/**
 * The variable an equation DEFINES, with the cell frame its LHS declares (if
 * any): a bare variable, or the §4.3 indexed-`faq` LHS form
 * `faq{expr: index(V, k...)}`.
 *
 * A DERIVATIVE LHS (`D(u)`) deliberately yields `undefined`: it defines no array
 * algebraically, so a stencil read of `u` at `i-1` there is a gather on the
 * solver's state, not a self-reference, and must not be dragged through the
 * well-foundedness table.
 */
function recurrenceLhsTarget(lhs: Expr): RecurrenceTarget | undefined {
  if (typeof lhs === 'string') return { varName: lhs, lhs }
  if (!isExprNode(lhs) || lhs.op !== 'faq') return undefined
  const inner = lhs.expr
  if (!isExprNode(inner) || inner.op !== 'index') return undefined
  const target = (inner.args ?? [])[0]
  if (typeof target !== 'string') return undefined
  return { varName: target, lhs, frame: lhs.output_idx, frameRanges: lhs.ranges }
}

/**
 * Report every ill-founded or unsequenceable causal self-reference in a
 * component's equations (esm-spec §4.3.1.1). Emits nothing for an equation
 * whose RHS contains no self-read, which is every equation in every document
 * that does not use the construct.
 *
 * Findings are pointed at the containing expression field,
 * `/models/<M>/equations/<i>/rhs` — the pointer convention §5.19.5 pins and the
 * one the reference checks already share.
 */
export function validateRecurrenceEquations(
  model: Model,
  componentPath: string,
  esmFile?: EsmFile,
): StructuralError[] {
  const errors: StructuralError[] = []
  const equations = model.equations ?? []
  if (equations.length === 0) return errors

  // Array-shaped unknowns are the only variables a causal self-reference can
  // define: a recurrence folds along an output AXIS, and a scalar has none.
  const arrayShaped = new Set(
    Object.entries(model.variables ?? {})
      .filter(([, v]) => Array.isArray(v.shape) && v.shape.length > 0)
      .map(([name]) => name),
  )
  if (arrayShaped.size === 0) return errors

  // esm-spec §4.3.1.2: a recurrence group's members count their peers' `index`
  // reads as causal reads, and their frames are compared once every member has
  // one.
  const groups = recurrenceGroups(model, esmFile)
  const frames: Array<{
    eqIdx: number
    varName: string
    frame: string
    axis?: number
    sameCell: string[]
  }> = []
  equations.forEach((equation, eqIdx) => {
    const target = recurrenceLhsTarget(equation.lhs as Expr)
    if (target === undefined || !arrayShaped.has(target.varName)) return
    const group = groups.find((g) => g.has(target.varName))
    const result: { frame?: string; axis?: number; sameCell?: string[] } = {}
    const found = checkRecurrenceEquation(
      equation.rhs as Expr,
      target,
      model.variables?.[target.varName]?.shape ?? [],
      `${componentPath}/equations/${eqIdx}/rhs`,
      esmFile,
      group,
      result,
    )
    errors.push(...found)
    if (found.length === 0 && group !== undefined && result.frame !== undefined) {
      frames.push({
        eqIdx,
        varName: target.varName,
        frame: result.frame,
        axis: result.axis,
        sameCell: result.sameCell ?? [],
      })
    }
  })
  const shown = (name: string): string => qualifiedName(componentPath, name)
  for (const g of groups) {
    const members = frames.filter((f) => g.has(f.varName))
    const first = members.find((m) => m.axis !== undefined)
    if (first === undefined) continue
    const differing = members.find(
      (m) => m.frame !== first.frame || (m.axis !== undefined && m.axis !== first.axis),
    )
    if (differing !== undefined) {
      errors.push({
        path: `${componentPath}/equations/${differing.eqIdx}/rhs`,
        code: ERROR_CODES.RECURRENCE_GROUP_AXIS_MISMATCH,
        message:
          `'${shown(differing.varName)}' and '${shown(first.varName)}' read each other as a recurrence group, ` +
          `but '${shown(differing.varName)}' does not sweep the same frame: every member shares one ` +
          'cell frame — the same `output_idx`, the same ranges — and one recurrence axis ' +
          '(esm-spec §4.3.1.2).',
        details: { variable: differing.varName, group: [...g].sort() },
      })
      continue
    }
    // Rule 1: the same-cell reads between members must admit an order.
    const cycle = firstCycle(
      new Map(members.map((m) => [m.varName, [...new Set(m.sameCell)].sort()])),
    )
    if (cycle !== undefined) {
      const at = members.find((m) => cycle.includes(m.varName))!
      errors.push({
        path: `${componentPath}/equations/${at.eqIdx}/rhs`,
        code: ERROR_CODES.RECURRENCE_NOT_WELLFOUNDED,
        message:
          'the members of a recurrence group read one another at the cell being written in a ' +
          `cycle (${cycle.map(shown).join(' -> ')}), so no order within the cell satisfies them. Reads ` +
          'between members at the same position must be acyclic (esm-spec §4.3.1.2 rule 1).',
        details: { variable: at.varName, cycle },
      })
    }
  }
  return errors
}

/** The first cycle a sorted DFS closes over `graph`, closed at its entry node. */
function firstCycle(graph: ReadonlyMap<string, string[]>): string[] | undefined {
  const state = new Map<string, number>()
  for (const root of [...graph.keys()].sort()) {
    if (state.has(root)) continue
    const chain = [root]
    const cursor = [0]
    state.set(root, 1)
    while (chain.length > 0) {
      const name = chain[chain.length - 1]
      const succ = graph.get(name) ?? []
      const i = cursor[cursor.length - 1]++
      if (i >= succ.length) {
        state.set(name, 2)
        chain.pop()
        cursor.pop()
        continue
      }
      const next = succ[i]
      if (state.get(next) === 1) return [...chain.slice(chain.indexOf(next)), next]
      if (state.get(next) === 2 || !graph.has(next)) continue
      state.set(next, 1)
      chain.push(next)
      cursor.push(0)
    }
  }
  return undefined
}

/**
 * The recurrence GROUP candidates of one model (esm-spec §4.3.1.2): each strongly
 * connected component of two or more observeds — in the §4.9.6 dependency graph
 * with every recurrence candidate's self-edge already dropped — whose members are
 * all array-shaped and whose every internal edge is carried by at least one
 * `index` read.
 *
 * This is the predicate the cycle exemptions (`observed_cycle`, the cadence
 * seeder) are gated on, never the well-foundedness verdict (CONFORMANCE_SPEC
 * §5.19.5): a group with an ill-founded read is still a candidate, so it reaches
 * the named `recurrence_*` diagnosis rather than collapsing to a cycle. A
 * component with a scalar member, or one held together by a bare read, is no
 * candidate and stays a cycle.
 */
export function recurrenceGroups(model: Model, esmFile?: EsmFile): Array<Set<string>> {
  const defs = observedDefinitions(model)
  if (defs.size < 2) return []
  const candidates = recurrenceCandidateNames(model, esmFile)
  const graph = new Map<string, Set<string>>()
  for (const [name, rhs] of defs) {
    const refs = new Set(unboundReferences(rhs).filter((ref) => defs.has(ref)))
    if (candidates.has(name)) refs.delete(name)
    graph.set(name, refs)
  }
  const out: Array<Set<string>> = []
  for (const comp of stronglyConnected(graph)) {
    if (comp.size < 2) continue
    if (![...comp].every((m) => isArrayShaped(model, m))) continue
    // At least one read inside the component must be OFFSET — not a plain
    // gather whose every index is a bare name. A cycle closed by same-cell
    // gathers alone has no axis to fold along and stays an observed_cycle.
    if (![...comp].some((u) => [...comp].some((v) => readsOffset(defs.get(u) as Expr, v)))) continue
    const internalByIndex = [...comp].every((u) =>
      [...(graph.get(u) ?? [])]
        .filter((v) => v !== u && comp.has(v))
        .every((v) => readsThroughIndex(defs.get(u) as Expr, v)),
    )
    if (internalByIndex) out.push(comp)
  }
  return out.sort((a, b) => ([...a].sort()[0] < [...b].sort()[0] ? -1 : 1))
}

/** Does `e` gather `name` through an `index` with an argument that is not a bare name? */
function readsOffset(e: Expr, name: string): boolean {
  const stack: unknown[] = [e]
  while (stack.length > 0) {
    const n = stack.pop()
    if (Array.isArray(n)) {
      stack.push(...n)
    } else if (n !== null && typeof n === 'object') {
      const node = n as { op?: unknown; args?: unknown[] }
      if (
        node.op === 'index' &&
        Array.isArray(node.args) &&
        node.args[0] === name &&
        node.args.slice(1).some((a) => typeof a !== 'string')
      ) {
        return true
      }
      stack.push(...Object.values(n as Record<string, unknown>))
    }
  }
  return false
}

/** Does `e` gather `name` through at least one `index` node? */
function readsThroughIndex(e: Expr, name: string): boolean {
  const stack: unknown[] = [e]
  while (stack.length > 0) {
    const n = stack.pop()
    if (Array.isArray(n)) {
      stack.push(...n)
    } else if (n !== null && typeof n === 'object') {
      const node = n as { op?: unknown; args?: unknown[] }
      if (node.op === 'index' && Array.isArray(node.args) && node.args[0] === name) return true
      stack.push(...Object.values(n as Record<string, unknown>))
    }
  }
  return false
}

/** Strongly connected components (Kosaraju, both passes iterative). */
function stronglyConnected(graph: ReadonlyMap<string, ReadonlySet<string>>): Array<Set<string>> {
  const visited = new Set<string>()
  const finish: string[] = []
  for (const root of [...graph.keys()].sort()) {
    if (visited.has(root)) continue
    visited.add(root)
    const stack: Array<[string, string[], number]> = [
      [root, [...(graph.get(root) ?? [])].sort(), 0],
    ]
    while (stack.length > 0) {
      const top = stack[stack.length - 1]
      if (top[2] >= top[1].length) {
        finish.push(top[0])
        stack.pop()
        continue
      }
      const next = top[1][top[2]++]
      if (!graph.has(next) || visited.has(next)) continue
      visited.add(next)
      stack.push([next, [...(graph.get(next) ?? [])].sort(), 0])
    }
  }
  const reverse = new Map<string, string[]>()
  for (const [u, vs] of graph) {
    for (const v of vs) {
      if (!graph.has(v)) continue
      if (!reverse.has(v)) reverse.set(v, [])
      reverse.get(v)!.push(u)
    }
  }
  const assigned = new Set<string>()
  const out: Array<Set<string>> = []
  for (const root of [...finish].reverse()) {
    if (assigned.has(root)) continue
    assigned.add(root)
    const comp = new Set<string>()
    const st = [root]
    while (st.length > 0) {
      const n = st.pop()!
      comp.add(n)
      for (const p of reverse.get(n) ?? []) {
        if (assigned.has(p)) continue
        assigned.add(p)
        st.push(p)
      }
    }
    out.push(comp)
  }
  return out
}

/** Whether `varName` is declared with a non-empty `shape` in this component. */
function isArrayShaped(model: Model, varName: string): boolean {
  const shape = model.variables?.[varName]?.shape
  return Array.isArray(shape) && shape.length > 0
}

/**
 * Whether the equation defining `varName` is a RECOGNIZED, well-founded causal
 * recurrence: the variable is array-shaped, its RHS contains at least one
 * self-read, and every self-read passes the §4.3.1.1 checks.
 *
 * This is the predicate that licenses dropping the self-edge `V -> V` from the
 * observed dependency graph, and it is deliberately the SAME code path as the
 * validator — `checkRecurrenceEquation` decides both. If the two could disagree,
 * a malformed self-reference could be exempted from cycle detection by one and
 * reported by the other, and which of the two ran first would decide whether the
 * document loaded.
 *
 * The exemption belongs to the construct that earns it. A self-reference the
 * analysis does NOT recognize is not an ordering within one variable — it is an
 * equation reading a name nothing binds — so it keeps its cycle rejection
 * (esm-spec §4.3.1.1, CONFORMANCE_SPEC §5.19.5: admitting a recurrence must not
 * weaken any cycle rejection). A scalar `x ~ x + 1` has no axis to fold along
 * and so can never qualify.
 */
export function isWellFoundedRecurrence(model: Model, varName: string, esmFile?: EsmFile): boolean {
  if (!isRecurrenceCandidate(model, varName, esmFile)) return false
  const shape = model.variables?.[varName]?.shape ?? []
  return (model.equations ?? []).every(({ lhs, rhs }) => {
    const target = recurrenceLhsTarget(lhs as Expr)
    if (target?.varName !== varName) return true
    // The path is unused: only the COUNT of findings matters here.
    return checkRecurrenceEquation(rhs as Expr, target, shape, '', esmFile).length === 0
  })
}

/**
 * Whether a defining equation of `varName` is in the RECURRENCE CHECKER'S
 * JURISDICTION: array-shaped, with at least one `index` self-read in its own
 * RHS — well founded or not.
 *
 * This, and not {@link isWellFoundedRecurrence}, is what the cadence seeder
 * needs, and the difference is load-bearing. Candidacy answers "does
 * {@link validateRecurrenceEquations} own the diagnosis for this equation?" A
 * MALFORMED array self-read (`index(V, k+1)`, `index(V, 2k)`, a self-read in a
 * `makearray` region) must be reported as `recurrence_not_wellfounded` /
 * `recurrence_unsupported_form` at the offending expression, because those codes
 * are the cross-binding contract (CONFORMANCE_SPEC §5.19.5). Gating the
 * seeder's self-edge on WELL-FOUNDEDNESS instead would make the cadence cycle
 * error fire first for exactly those documents and collapse the whole file to a
 * single `load_error`, losing the code — the same masking defect this feature
 * started as, merely moved from the legal case to the illegal one.
 *
 * Candidacy is still narrow where it matters, which is what keeps §5.19.5's
 * converse duty. A self-reference with NO `index` read at all (a bare `V ~ V + 1`,
 * scalar or array-shaped) is not a recurrence in any sense and nothing else will
 * report it, so it keeps its `CadenceCycleError`; and a cycle through two
 * DISTINCT variables never reaches this predicate.
 */
export function isRecurrenceCandidate(model: Model, varName: string, esmFile?: EsmFile): boolean {
  return recurrenceCandidateNames(model, esmFile).has(varName)
}

/**
 * Every variable {@link isRecurrenceCandidate} holds for, whose self-edge `V -> V`
 * the cycle checks drop: array-shaped, with an `index` self-read in one of its
 * equations. An array defined in pieces has several (esm-spec §6.3.1).
 *
 * An equation for one element, `V[3] ~ …`, counts when its self-reads all name
 * earlier cells. The recurrence check reports nothing for it, so a read that is not
 * earlier stays with the cycle checks.
 */
export function recurrenceCandidateNames(model: Model, esmFile?: EsmFile): Set<string> {
  const names = new Set<string>()
  const elements = new Map<string, boolean>()
  for (const equation of model.equations ?? []) {
    const lhs = equation.lhs as Expr
    const element = isExprNode(lhs) && lhs.op === 'index' ? lhs.args?.[0] : undefined
    const varName = typeof element === 'string' ? element : recurrenceLhsTarget(lhs)?.varName
    if (varName === undefined || !isArrayShaped(model, varName)) continue
    const { reads, bare } = collectReads(equation.rhs as Expr, varName, esmFile)
    if (reads.length === 0) continue
    if (element === undefined) {
      names.add(varName)
      continue
    }
    const axes = cellAxes(lhs, equation.rhs as Expr, [], [])
    if (axes.length === 0) continue
    const earlier = !bare && 'sameCell' in checkSelfReads(reads, varName, axes, new Map(), '')
    elements.set(varName, earlier && (elements.get(varName) ?? true))
  }
  for (const [name, earlier] of elements) if (earlier) names.add(name)
  return names
}

/** Every `index(varName, ...)` read in `rhs`, plus whether a BARE read occurs. */
function collectReads(
  rhs: Expr,
  varName: string,
  esmFile: EsmFile | undefined,
): { reads: SelfRead[]; bare: boolean } {
  return collectReadsOf(rhs, new Set([varName]), esmFile)
}

/** {@link collectReads} over several names at once — a recurrence group's members. */
function collectReadsOf(
  rhs: Expr,
  names: ReadonlySet<string>,
  esmFile: EsmFile | undefined,
): { reads: SelfRead[]; bare: boolean } {
  const reads: SelfRead[] = []
  const state = { bare: false }
  collectSelfReads(rhs, names, esmFile, [], false, reads, state)
  return { reads, bare: state.bare }
}

/**
 * One axis of the array a recurrence defines, in the terms of the right-hand side:
 * the cell being written is `symbol + shift` along it. `shift` is undefined where it
 * is not known, and `uneven` marks a cell that is no constant shift of the symbol.
 * `loop` is the output index of the equation's frame that writes the axis. An axis a
 * literal subscript writes has none: the cell is `shift` itself, and `symbol`, which
 * no index reads, is its text.
 */
interface CellAxis {
  symbol: string
  loop?: string
  shift: number | undefined
  uneven?: boolean
}

/** The first index a range takes and its step, 0 for a range of one index. */
function rangeFirstStep(spec: unknown): [number, number] | undefined {
  if (rangeSetName(spec) !== undefined) return [1, 1]
  if (!Array.isArray(spec) || (spec.length !== 2 && spec.length !== 3)) return undefined
  const first = integerLiteral(spec[0])
  const step = spec.length === 3 ? integerLiteral(spec[1]) : 1
  if (first === undefined || step === undefined) return undefined
  const last = integerLiteral(spec[spec.length - 1])
  const one = last !== undefined && Math.abs(last - first) < Math.abs(step)
  return [first, one ? 0 : step]
}

/**
 * The axes of the array an equation defines, in the array's own order, given the
 * output indices `frame` of its cell frame and its declared `shape`.
 *
 * `faq{k}(w[k + 1]) ~ faq{i}(…)` writes cell `k + 1` from the element of the
 * right-hand side that aligns with it (esm-spec §4.3.4), and a self-read names a
 * cell of `w`: it is measured from the cell written, not from `k` or `i`. A left-hand
 * side that is a bare name, or whose subscripts are anything but literals and its
 * output indices shifted by integers, has its own output indices for axes.
 */
function cellAxes(lhs: Expr, rhs: Expr, frame: string[], shape: readonly string[]): CellAxis[] {
  const own = frame.map((symbol): CellAxis => ({ symbol, loop: symbol, shift: 0 }))
  const gather = isExprNode(lhs) && lhs.op === 'faq' ? lhs.expr : lhs
  if (!isExprNode(gather) || gather.op !== 'index') return own
  const axes: CellAxis[] = []
  const axisOf = new Map<string, number>()
  for (const sub of (gather.args ?? []).slice(1)) {
    const at = integerLiteral(sub)
    if (at !== undefined) {
      axes.push({ symbol: String(at), shift: at })
      continue
    }
    const [symbol, shift] = shiftedIndex(sub) ?? []
    if (symbol === undefined || axisOf.has(symbol) || !frame.includes(symbol)) return own
    axisOf.set(symbol, axes.length)
    axes.push({ symbol, loop: symbol, shift })
  }
  if (axisOf.size !== frame.length) return own
  const read = isExprNode(rhs) && rhs.op === 'faq' ? (rhs.output_idx ?? []) : []
  if (read.length > frame.length) return axes
  const rangesOf = (e: Expr): Record<string, unknown> =>
    ((e as { ranges?: unknown }).ranges ?? {}) as Record<string, unknown>
  const [lhsRanges, rhsRanges] = [rangesOf(lhs), rangesOf(rhs)]
  // The index set each axis is over: its range's, else the declared one.
  const declared = shape.length === axes.length ? shape : []
  const sets = axes.map(({ loop }, d) =>
    loop === undefined ? undefined : (rangeSetName(lhsRanges[loop]) ?? declared[d]),
  )
  const named = read.map((s) => rangeSetName(rhsRanges[s]))
  const once = (set: string | undefined, among: Array<string | undefined>): boolean =>
    set !== undefined && among.indexOf(set) >= 0 && among.indexOf(set) === among.lastIndexOf(set)
  const byName = named.every((n) => once(n, named) && once(n, sets))
  read.forEach((symbol, p) => {
    if (typeof symbol !== 'string') return
    const axis = axes[byName ? sets.indexOf(named[p]) : axisOf.get(frame[p]!)!]!
    const [written, own] = [lhsRanges[axis.loop!], rhsRanges[symbol]]
    axis.symbol = symbol
    if (byName && rangeSetName(written) === undefined) {
      axis.shift = 0 // both are the index set's own coordinate
      return
    }
    if (deepEqual(written, own)) return
    const [w, o] = [rangeFirstStep(written), rangeFirstStep(own)]
    if (w === undefined || o === undefined) {
      axis.shift = undefined
      return
    }
    axis.shift = w[0] + axis.shift! - o[0]
    axis.uneven = w[1] !== 0 && w[1] !== o[1]
  })
  return axes
}

/**
 * The lag analysis: every causal read is affine in its frame symbol with coefficient
 * 1 on every axis and strictly earlier on exactly one, the same for all of them.
 * Gives that axis (none when every read is of a peer at the cell being written) and
 * the peers read at that cell, or why the reads are not well founded.
 */
function checkSelfReads(
  reads: readonly SelfRead[],
  varName: string,
  axes: readonly CellAxis[],
  frameEnv: ReadonlyMap<string, Bounds>,
  path: string,
): { axis?: number; sameCell: string[] } | { message: string; symbol?: string } {
  const shown = qualifiedName(path, varName)
  const finding = (message: string, symbol?: string) => ({ message, symbol })
  let axis: number | undefined
  const sameCell: string[] = []
  for (const read of reads) {
    if (read.args.length !== axes.length) {
      return finding(
        `a causal self-read of '${shown}' supplies ${read.args.length} indices but its frame ` +
          `has ${axes.length} axes; every self-read indexes every axis ` +
          '(esm-spec §4.3.1.1).',
      )
    }
    const env = new Map(frameEnv)
    for (const [k, v] of read.env) env.set(k, v)

    let lagged: number | undefined
    // Whether every value of the recurrence-axis lag was shown `>= 1`. A
    // self-read need not be; a PEER read must be (esm-spec §4.3.1.2).
    let proven = true
    for (let d = 0; d < read.args.length; d++) {
      const { symbol: sym, loop, shift, uneven } = axes[d]
      const affine = uneven ? undefined : affineInSym(read.args[d], sym, env)
      if (affine === undefined) {
        return finding(
          `index ${d} of a causal self-read of '${shown}' is not affine in its frame symbol ` +
            `'${sym}'. A self-read names a position RELATIVE to the cell being written ` +
            `(\`${sym} - 1\`, \`${sym} - a\`, \`${sym} - a - 2\`), which is what makes the ` +
            'recurrence axis and its direction decidable (esm-spec §4.3.1.1). ' +
            `If the offset is read from data (\`${sym} - index(lag, ${sym})\`), it has no direct ` +
            'spelling; contract it instead: either order the axis so the predecessor is the ' +
            'preceding position and the lag is the constant 1, or range a contracted index `a` ' +
            "over the lag's bounds and select the matching term with " +
            `\`ifelse(index(lag, ${sym}) == a, <term reading index(${varName}, ${sym} - a)>, 0)\`.`,
        )
      }
      // The COEFFICIENT is the half that must be provable: without it the read
      // names no position relative to the cell being written, and which axis the
      // recurrence folds along is undecidable (esm-spec §4.3.1.1).
      // The cell on a literal axis is that literal, so there the coefficient is 0.
      if (affine.coef !== 1 && !(loop === undefined && affine.coef === 0)) {
        return finding(
          `index ${d} of a causal self-read of '${shown}' carries its frame symbol '${sym}' ` +
            `with coefficient ${affine.coef}, not 1, so it does not name a position relative to ` +
            'the cell being written (esm-spec §4.3.1.1).',
        )
      }
      // The lag's SIGN, by contrast, need not be provable. An unbounded constant
      // part means this axis IS the recurrence axis, unproven — not the identity
      // and not a rejection. The cells where the lag would turn out non-causal
      // cannot be read at all, because the sweep has not published them, so the
      // fail-closed read is what stands in for the missing proof.
      if (affine.konst === undefined || shift === undefined) {
        if (lagged !== undefined) {
          return finding(
            `a causal self-read of '${shown}' is offset on more than one axis. A recurrence ` +
              'folds along exactly ONE axis; every other index must be the bare frame symbol ' +
              '(esm-spec §4.3.1.1).',
            sym,
          )
        }
        lagged = d
        proven = false
        continue
      }
      // lag = cell - arg, so the symbol-free part's bounds invert.
      const [lagLo, lagHi] = [shift - affine.konst[1], shift - affine.konst[0]]
      // Exactly [0, 0]: the read stays on this axis's own cell, so this axis is
      // simply not the recurrence axis. Not an error on its own — a
      // multi-dimensional recurrence reads `index(V, i, j-1)`.
      if (lagLo === 0 && lagHi === 0) continue
      if (lagHi <= 0) {
        return finding(
          `index ${d} of a causal self-read of '${shown}' names the cell being written, or a ` +
            `later one, on axis '${sym}'. A causal self-reference reads strictly EARLIER ` +
            'positions; no sweep order can satisfy a same-cell or forward read ' +
            '(esm-spec §4.3.1.1).',
          sym,
        )
      }
      // Everything left either provably leads (`lagLo >= 1`) or STRADDLES zero.
      // Straddling is admitted: the cells where the lag is not strictly earlier
      // are excluded by a guard in the body, and fault if they are not.
      if (lagged !== undefined) {
        return finding(
          `a causal self-read of '${shown}' is offset on more than one axis. A recurrence ` +
            'folds along exactly ONE axis; every other index must be the bare frame symbol ' +
            '(esm-spec §4.3.1.1).',
          sym,
        )
      }
      lagged = d
      proven = proven && lagLo >= 1
    }

    if (lagged === undefined && read.target !== varName) {
      // A read of a PEER at the cell being written is an ordering WITHIN the
      // cell (esm-spec §4.3.1.2 rule 1); the group check rejects it only if
      // such reads form a cycle.
      sameCell.push(read.target)
      continue
    }
    if (lagged === undefined) {
      return finding(
        `a causal read of '${qualifiedName(path, read.target)}' in the definition of '${shown}' is at the same cell ` +
          `on every axis, so it defines '${shown}' in terms of a value at the cell being ` +
          'written rather than of an earlier position (esm-spec §4.3.1.1, §4.3.1.2).',
      )
    }
    if (read.target !== varName && !proven) {
      return finding(
        `the read of '${qualifiedName(path, read.target)}' in the definition of '${shown}' — a peer in its ` +
          `recurrence group — is not provably strictly earlier on axis '${axes[lagged].symbol}'. ` +
          'A read of a PEER must be strictly earlier for every value of its lag ' +
          '(esm-spec §4.3.1.2): unlike a self-read, whose same-cell values simply have not been ' +
          'published, a same-position read of another variable would make the result depend ' +
          'on which member is evaluated first.',
        axes[lagged].symbol,
      )
    }
    if (axis === undefined) {
      axis = lagged
    } else if (axis !== lagged) {
      return finding(
        `the causal self-reads of '${shown}' disagree on the recurrence axis: one folds along ` +
          `'${axes[axis].symbol}' and another along '${axes[lagged].symbol}'. A definition folds ` +
          'along exactly one axis (esm-spec §4.3.1.1).',
        axes[lagged].symbol,
      )
    }
  }
  return { axis, sameCell }
}

/**
 * The per-equation rule. Returns at most ONE finding: the shapes below are not
 * independent defects to enumerate but competing explanations of the same
 * malformed read, and the first one that applies is the one an author can act
 * on. Ordered from the most structural (no array exists to sweep) to the most
 * arithmetic (this lag points the wrong way).
 */
function checkRecurrenceEquation(
  rhs: Expr,
  target: RecurrenceTarget,
  shape: readonly string[],
  path: string,
  esmFile: EsmFile | undefined,
  group?: ReadonlySet<string>,
  result?: { frame?: string; axis?: number; sameCell?: string[] },
): StructuralError[] {
  const varName = target.varName
  const shown = qualifiedName(path, varName)
  // The names whose `index` reads are causal reads here: `varName`, plus — for
  // a member of a §4.3.1.2 recurrence group — every peer.
  const names = new Set<string>([varName, ...(group ?? [])])
  const { reads, bare } = collectReadsOf(rhs, names, esmFile)
  if (reads.length === 0) return []

  const finding = (code: string, message: string, axis?: string): StructuralError[] => [
    { path, code, message, details: { variable: varName, recurrence_axis: axis ?? null } },
  ]

  if (bare) {
    return finding(
      ERROR_CODES.RECURRENCE_NOT_WELLFOUNDED,
      `'${shown}' is read bare inside its own defining equation as well as through \`index\`. ` +
        'A bare read names the whole array, which does not exist while the recurrence sweeps it ' +
        '(esm-spec §4.3.1.1).',
    )
  }

  if (reads.some((r) => r.unsequenceable)) {
    return finding(
      ERROR_CODES.RECURRENCE_UNSUPPORTED_FORM,
      `a causal self-read of '${shown}' is reached only through a construct that evaluates its ` +
        'operand whole — a `makearray` region value, or a ' +
        '`reshape`/`transpose`/`concat`/`broadcast` operand — so no cell-by-cell sweep can ' +
        "supply it. A `makearray`'s region order fixes which write WINS, not the order cells are " +
        'EVALUATED in (esm-spec §4.3.1.1, §4.3.2); write the recurrence as one `faq` with ' +
        'the base case as an `ifelse` guard in the body.',
    )
  }

  // The cell frame: the indexed-`faq` LHS's own indices, else the RHS
  // aggregate's.
  const rhsFrame = isExprNode(rhs) && rhs.op === 'faq' ? rhs.output_idx : undefined
  const frame = target.frame ?? rhsFrame
  if (frame === undefined) {
    return finding(
      ERROR_CODES.RECURRENCE_UNSUPPORTED_FORM,
      `the definition of '${shown}' reads '${shown}' at another position, but the equation ` +
        'declares no cell frame to sweep: its RHS is not a `faq` over the ' +
        "variable's axes and its LHS is not the indexed-`faq` form " +
        `\`faq{expr: index(${varName}, k…)}\` (esm-spec §4.3.1.1).`,
    )
  }
  // `output_idx` admits the integer 1 as a literal singleton dimension. A
  // literal has no symbol to fold along, so it cannot be a recurrence axis.
  if (frame.length === 0 || frame.some((n) => typeof n !== 'string' || /^-?\d+$/.test(n))) {
    return finding(
      ERROR_CODES.RECURRENCE_UNSUPPORTED_FORM,
      `the recurrence definition of '${shown}' has no symbolic output index to fold along ` +
        `(${JSON.stringify(frame)}); a literal singleton dimension cannot be a recurrence axis ` +
        '(esm-spec §4.3.1.1).',
    )
  }
  const frameNames = frame as string[]

  // The frame symbols' own bounds come from the DEFINING aggregate's `ranges`;
  // a read's captured scope refines them with whatever inner symbols it saw.
  const frameEnv = new Map<string, Bounds>(
    isExprNode(rhs) && rhs.op === 'faq' ? rangeBounds(rhs, esmFile) : [],
  )

  const axes = cellAxes(target.lhs, rhs, frameNames, shape)
  const checked = checkSelfReads(reads, varName, axes, frameEnv, path)
  if (!('sameCell' in checked)) {
    return finding(ERROR_CODES.RECURRENCE_NOT_WELLFOUNDED, checked.message, checked.symbol)
  }
  const { axis, sameCell } = checked
  // The ranges are the frame-declaring `faq`'s: the indexed-`faq` LHS's own
  // when the LHS is that form, else the RHS aggregate's.
  const ranges = ((target.frame !== undefined
    ? target.frameRanges
    : isExprNode(rhs) && rhs.op === 'faq'
      ? rhs.ranges
      : undefined) ?? {}) as Record<string, unknown>
  // Every output index declares a range, and the recurrence axis is a unit-step
  // interval that starts at 1. That axis is the array's: an indexed left-hand side
  // may write some of its cells (esm-spec §6.3.1), so a literal interval there is not
  // the axis and is not judged.
  const undeclared = frameNames.find((n) => ranges[n] === undefined || ranges[n] === null)
  if (undeclared !== undefined) {
    return finding(
      ERROR_CODES.RECURRENCE_NOT_WELLFOUNDED,
      `axis '${undeclared}' of the recurrence definition of '${shown}' has no declared range. ` +
        "The sweep's order is read off the frame's ranges, so a recurrence declares one for " +
        'every output index (esm-spec §4.3.1.1).',
      undeclared,
    )
  }
  const sym = axis === undefined ? undefined : axes[axis].loop
  if (sym !== undefined && !(target.frame !== undefined && Array.isArray(ranges[sym]))) {
    const defect = axisRangeDefect(ranges[sym], esmFile)
    if (defect !== undefined) {
      return finding(
        ERROR_CODES.RECURRENCE_NOT_WELLFOUNDED,
        `the recurrence axis '${sym}' of the definition of '${shown}' ${defect}. ` +
          `A self-read \`index(${varName}, …)\` names a position of the array, counted from 1, ` +
          'so a recurrence folds along a range that takes 1, 2, 3, … in order ' +
          '(esm-spec §4.3.1.1).',
        sym,
      )
    }
  }
  if (result !== undefined) {
    // The frame, for the §4.3.1.2 comparison across a group's members: output
    // indices, each axis's range as the validator resolves it, and the axis.
    result.frame = JSON.stringify([
      frameNames,
      frameNames.map((n) => {
        const spec = ranges[n]
        const b = spec === undefined ? undefined : symbolBounds(spec, esmFile)
        return b ?? JSON.stringify(spec ?? null)
      }),
    ])
    result.axis = axis
    result.sameCell = sameCell
  }
  return []
}
