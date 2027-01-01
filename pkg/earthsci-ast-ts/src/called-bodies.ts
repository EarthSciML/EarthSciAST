/**
 * What the body of a called definition does with the call (esm-spec §9.6.3
 * constraint 5): the three uses that are refused.
 *
 * "Captured names". A name a body spells that is neither a parameter nor a loop
 * symbol the body binds is read in the component where the call stands. When
 * that component declares it, and a node around the call binds it as a loop
 * symbol, the expansion would read the loop index where the body names the
 * variable. Such a document is refused with `operator_free_name_captured`. A
 * free name that is not declared is the loop index of the caller, which a body
 * may read.
 *
 * "Captured arguments". The reverse: a call passes a variable of its component
 * for a parameter that the body reads inside a loop of that name, so the
 * expansion would read the loop index where the call names the variable. Such a
 * document is refused with `operator_argument_captured`. A name that a loop
 * around the call binds is that loop's index, which a call may pass.
 *
 * "Calls in scalar fields". A parameter fills a scalar field when the body
 * spells it there, or passes it on to a parameter that does. A call or any other
 * expression node bound to it is refused with `operator_field_bound_to_call`: the
 * field takes a literal, and a node is none, whatever its value.
 */

import { CapturedArguments } from './captured-arguments.js'
import { ERROR_CODES } from './errors.js'
import { freeLeaves } from './flatten-template-registry.js'
import { compareUtf8 } from './json-rewrite.js'
import { EsmMachineryError, structuralParams } from './lower-expression-templates.js'
import { isObject } from './object-utils.js'
import { NO_LOOPS, type BodyView, visitInLoops } from './operator-definitions.js'

/** What the calls in a tree read. */
interface CalledReads {
  /** Each name some body spells that no loop of the tree binds, with the definition whose body it is. */
  free: Map<string, string>
  /**
   * Each such name a loop of the tree binds, keyed by {@link captureKey}. `loop`
   * is the parameter of the enclosing definition that names the loop, or
   * `undefined` when the loop has the name itself.
   */
  captured: Map<string, { loop: string | undefined; name: string; definition: string }>
  /** The parameters of the body the tree is that fill a scalar field. */
  fields: Set<string>
  /** The references of the tree, each with the loop symbols around it. */
  calls: { call: Record<string, unknown>; bound: ReadonlySet<string> }[]
}

/** Checks the calls that `definitions`, the registry of the component `owner`, resolve. */
export class CalledBodies {
  /** What each definition's body reads, computed once. */
  private readonly bodies = new Map<string, CalledReads>()
  private readonly arguments: CapturedArguments
  constructor(
    private readonly definitions: Record<string, unknown>,
    private readonly owner: string,
    private readonly lowering?: {
      /** Whether a rewrite may replace a node of a written body by a name or a number. */
      mayBecomeLeaf: (node: Record<string, unknown>) => boolean
      rewrite: (node: unknown, scope: string, view: BodyView) => unknown
    },
    private readonly fieldsOnly = false,
  ) {
    this.arguments = new CapturedArguments(definitions)
  }

  /**
   * Refuse a call in the body of any definition, called or not, that is bound to
   * a parameter which fills a scalar field.
   */
  checkDefinitions(): void {
    const fields = new CalledBodies(this.definitions, this.owner, this.lowering, true)
    for (const [name, decl] of Object.entries(this.definitions)) {
      if (isObject(decl)) fields.body(name, decl)
    }
  }

  /**
   * Refuse `tree`, an expression or a field of a component that declares
   * `declared`, when a loop captures a declared name, whether the body or the
   * call spells it, or when a call is bound to a parameter which fills a scalar
   * field.
   */
  check(tree: unknown, declared: ReadonlySet<string>, scope: string): void {
    const reads = this.scan(tree, new Set(), scope)
    const [hit] = [...reads.captured.values()]
      .filter(({ loop, name }) => loop === undefined && declared.has(name))
      .sort((a, b) => compareUtf8(a.name, b.name))
    if (hit !== undefined) {
      const { name, definition } = hit
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_FREE_NAME_CAPTURED,
        `${scope}: the body of definition '${definition}' reads the variable '${name}', and a loop ` +
          `over '${name}' is around the call, so the body would read the loop index. Rename the ` +
          `loop, or pass the variable as a parameter (esm-spec §9.6.3 constraint 5)`,
      )
    }
    for (const { call, bound } of reads.calls) {
      const captured = this.arguments.find(call, bound, declared)
      if (captured === undefined) continue
      const { name, definition, param } = captured
      throw new EsmMachineryError(
        ERROR_CODES.OPERATOR_ARGUMENT_CAPTURED,
        `${scope}: the variable '${name}' is passed for the parameter '${param}' of definition ` +
          `'${definition}', whose body reads '${param}' inside a loop over '${name}', so the body ` +
          `would read the loop index. Rename the loop or the variable (esm-spec §9.6.3 constraint 5)`,
      )
    }
  }

  private body(name: string, decl: Record<string, unknown>): CalledReads {
    const known = this.bodies.get(name)
    if (known !== undefined) return known
    const params = new Set((decl.params as string[] | undefined) ?? [])
    const reads = this.scan(decl.body, params, `${this.owner}.operators.${name}`)
    for (const p of structuralParams(decl.body, params, false)) reads.fields.add(p)
    if (!this.fieldsOnly) {
      const leaves = new Set<string>()
      freeLeaves(decl.body, NO_LOOPS, leaves)
      for (const n of leaves) if (!params.has(n) && !n.includes('.')) reads.free.set(n, name)
    }
    this.bodies.set(name, reads)
    return reads
  }

  /**
   * What the references in `tree`, a body with `params` or a component's field,
   * read through the definitions they name. `scope` names the tree in a refusal.
   */
  private scan(tree: unknown, params: Set<string>, scope: string): CalledReads {
    const out: CalledReads = { free: new Map(), captured: new Map(), fields: new Set(), calls: [] }
    const capture = (loop: string | undefined, name: string, definition: string): void => {
      const key = JSON.stringify([loop, name])
      if (!out.captured.has(key)) out.captured.set(key, { loop, name, definition })
    }
    const view = { params, lit: new Map(), kinds: new Map() }
    visitInLoops(tree, view, (n, bound) => {
      if (n.op !== 'apply_operator' || typeof n.name !== 'string') return
      const decl = Object.hasOwn(this.definitions, n.name) ? this.definitions[n.name] : undefined
      if (!isObject(decl)) return
      out.calls.push({ call: n, bound })
      const inner = this.body(n.name, decl)
      const bindings = isObject(n.bindings) ? n.bindings : {}
      for (const [param, value] of Object.entries(bindings)) {
        if (!inner.fields.has(param)) continue
        let given = value
        if (isObject(value) && value.op !== 'apply_operator' && this.lowering) {
          if (!this.fieldsOnly) given = this.lowering.rewrite(value, scope, view)
          else if (this.lowering.mayBecomeLeaf(value)) continue // judged where it is used
        }
        if (isObject(given)) {
          const what =
            given.op === 'apply_operator'
              ? `a call of '${String(given.name)}'`
              : `an expression ('${String(given.op)}')`
          throw new EsmMachineryError(
            ERROR_CODES.OPERATOR_FIELD_BOUND_TO_CALL,
            `${scope}: ${what} is bound to the parameter '${param}' of ` +
              `definition '${n.name}', which fills a scalar field, where only a literal may stand. ` +
              `Write the literal in its place (esm-spec §9.6.3 constraint 5)`,
          )
        }
        if (typeof given === 'string' && params.has(given)) out.fields.add(given)
      }
      const loopParams = [...bound].filter((s) => params.has(s))
      for (const [name, definition] of inner.free) {
        if (bound.has(name) && !params.has(name)) capture(undefined, name, definition)
        else if (!out.free.has(name)) out.free.set(name, definition)
        for (const p of loopParams) capture(p, name, definition)
      }
      for (const { loop, name, definition } of inner.captured.values()) {
        if (loop === undefined) {
          capture(undefined, name, definition)
          continue
        }
        const given = bindings[loop]
        if (typeof given !== 'string') continue
        if (params.has(given)) capture(given, name, definition)
        else if (given === name) capture(undefined, name, definition)
      }
    })
    return out
  }
}

/** The variables, species and parameters `component` declares. */
export function declaredNames(component: unknown): Set<string> {
  const names = new Set<string>()
  if (!isObject(component)) return names
  for (const block of [component.variables, component.species, component.parameters]) {
    if (isObject(block)) for (const n of Object.keys(block)) names.add(n)
  }
  return names
}

/** The names `component` and its subsystems at any depth declare. */
export function namesDeclaredBelow(component: unknown): Set<string> {
  const names = declaredNames(component)
  if (isObject(component) && isObject(component.subsystems)) {
    for (const sub of Object.values(component.subsystems)) {
      for (const n of namesDeclaredBelow(sub)) names.add(n)
    }
  }
  return names
}
