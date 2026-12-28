/**
 * Where the arguments of a call land in the body of the called definition
 * (esm-spec §9.6.3 constraint 5, "Captured arguments").
 *
 * Substitution puts an argument where the body spells the parameter. When a loop
 * is around the parameter there, and the argument reads a name that the loop
 * binds, the expansion reads the loop index. What a definition's expansion puts
 * around each of its parameters is computed once, without expanding anything.
 */

import { exprChildren, joinNames } from './flatten-template-registry.js'
import { compareUtf8 } from './json-rewrite.js'
import { isObject } from './object-utils.js'
import { NO_LOOPS, namesBoundIn } from './operator-definitions.js'

/** The definition whose body reads a parameter inside a loop, and the parameter. */
interface Origin {
  definition: string
  param: string
}

/**
 * The loops around an expression, each with the parameter that brought the
 * expression into it, or `undefined` for a loop of the body the expression is in.
 */
type Around = ReadonlyMap<string, Origin | undefined>

/** What an expansion does with the names it is given. */
interface Landing {
  /** For each parameter it reads, the loops around it. */
  params: Map<string, Map<string, Origin>>
  /** The names it reads that are no parameter and that no loop in it binds. */
  names: Set<string>
  /** Loops surrounding every read of each parameter. */
  always: Map<string, Set<string>>
  /** The names its own calls pass into a loop of that name. */
  captured: Map<string, Origin>
  /** The parameters that name a loop. */
  loopParams: Set<string>
}

const emptyLanding = (): Landing => ({
  params: new Map(),
  names: new Set(),
  always: new Map(),
  captured: new Map(),
  loopParams: new Set(),
})

/** Finds the captured arguments of the calls that `definitions`, a component's registry, resolves. */
export class CapturedArguments {
  private readonly landings = new Map<string, Landing>()

  constructor(private readonly definitions: Record<string, unknown>) {}

  /**
   * The first name of `declared` that the reference `call`, or a call in the body
   * it names, passes into a loop of that name, with the definition and the
   * parameter that is read there. `call` stands inside loops over `bound`, whose
   * names are loop indices.
   */
  find(
    call: Record<string, unknown>,
    bound: ReadonlySet<string>,
    declared: ReadonlySet<string>,
  ): (Origin & { name: string }) | undefined {
    const callee = this.callee(call, new Map())
    let { captured } = callee
    const mayCapture = [...callee.params.values()].some((loops) =>
      [...loops.keys()].some((loop) => declared.has(loop)),
    )
    if (mayCapture) {
      const out = emptyLanding()
      new LandingWalk(this, '', new Map(), out).walk(call, bound, NO_LOOPS, new Map())
      captured = out.captured
    }
    const [hit] = [...captured]
      .filter(([name]) => declared.has(name))
      .sort(([a], [b]) => compareUtf8(a, b))
    return hit && { name: hit[0], ...hit[1] }
  }

  /**
   * The {@link Landing} of what the reference `call` names. The call stands in a
   * body whose parameters give loops the names `loopNames`.
   */
  callee(call: Record<string, unknown>, loopNames: ReadonlyMap<string, string>): Landing {
    const name = String(call.name)
    const generic = this.landing(name, [])
    if (generic.loopParams.size === 0) return generic
    const bindings = isObject(call.bindings) ? call.bindings : {}
    const given: [string, string][] = []
    for (const p of [...generic.loopParams].sort(compareUtf8)) {
      const v = bindings[p]
      if (typeof v === 'string') given.push([p, loopNames.get(v) ?? v])
    }
    return this.landing(name, given)
  }

  /**
   * The names, as `call` spells them, that it gives by other parameters to loops
   * around `param`, and that no loop of the body itself has there. In the argument
   * for `param` such a name is the index of that loop.
   */
  loopsNamedBy(
    call: Record<string, unknown>,
    param: string,
    loopNames: ReadonlyMap<string, string>,
  ): string[] {
    const generic = this.landing(String(call.name), [])
    const loops = [...(generic.params.get(param)?.keys() ?? [])]
    const own = new Set(loops.filter((loop) => !generic.loopParams.has(loop)))
    const bindings = isObject(call.bindings) ? call.bindings : {}
    return loops
      .filter((loop) => generic.loopParams.has(loop))
      .map((p) => bindings[p])
      .filter((v) => typeof v === 'string')
      .filter((v) => !own.has(loopNames.get(v) ?? v))
  }

  /**
   * The {@link Landing} of the definition `name` for a call that binds
   * `loopNames` to the parameters which name its loops. Computed once.
   */
  private landing(name: string, loopNames: [string, string][]): Landing {
    const key = JSON.stringify([name, loopNames])
    const known = this.landings.get(key)
    if (known !== undefined) return known
    const out = emptyLanding()
    this.landings.set(key, out)
    const decl = Object.hasOwn(this.definitions, name) ? this.definitions[name] : undefined
    if (!isObject(decl)) return out
    const own = ((decl.params as string[] | undefined) ?? []).map((p): [string, string] => [p, p])
    const walk = new LandingWalk(this, name, new Map([...own, ...loopNames]), out)
    walk.walk(decl.body, NO_LOOPS, NO_LOOPS, new Map())
    return out
  }
}

/**
 * Fills `out` from the body of `definition`, whose parameters are `params`, each
 * with the name it gives a loop; or from a call in a field of a component, which
 * has no parameters.
 */
class LandingWalk {
  private readonly view: Parameters<typeof namesBoundIn>[2]

  constructor(
    private readonly args: CapturedArguments,
    private readonly definition: string,
    private readonly params: ReadonlyMap<string, string>,
    private readonly out: Landing,
  ) {
    this.view = { params: new Set(params.keys()), lit: new Map(), kinds: new Map() }
  }

  /**
   * Record what the expression `x` reads. `bound` holds the names of the loops
   * around it where it is written, and `indices` the names that are a loop's index
   * there: those of the parameters that name one, and those the call gives a loop.
   * `around` holds the loops that are around it in the expansion: those same
   * loops, and those of the definitions it is passed to.
   */
  walk(
    x: unknown,
    bound: ReadonlySet<string>,
    indices: ReadonlySet<string>,
    around: Around,
    always: ReadonlySet<string> = NO_LOOPS,
    mixed: ReadonlySet<string> = NO_LOOPS,
  ): void {
    if (typeof x === 'string') {
      if (indices.has(x)) return
      if (this.params.has(x)) this.param(x, around, always, mixed)
      else this.name(x, bound, mixed.has(x) ? new Map() : around)
      return
    }
    if (!isObject(x) || typeof x.op !== 'string') return
    if (x.op === 'apply_operator') {
      this.call(x, bound, indices, around, always, mixed)
      return
    }
    if (x.op === 'enum') return // its `args` name an enum and a member
    const symbols = namesBoundIn(x, NO_LOOPS, this.view)
    // A `ranges` key is no substitution site (esm-spec §9.6.1).
    const keys = isObject(x.ranges) ? Object.keys(x.ranges) : []
    if (symbols.size > 0 || keys.length > 0) {
      const own = [...symbols].filter((s) => this.params.has(s))
      for (const p of own) this.out.loopParams.add(p)
      const loops = [...[...symbols].map((s) => this.params.get(s) ?? s), ...keys]
      always = new Set([...always, ...loops])
      bound = new Set([...bound, ...loops])
      indices = new Set([...indices, ...own])
      around = new Map([...around, ...loops.map((s): [string, undefined] => [s, undefined])])
    }
    for (const child of [...joinNames(x), ...exprChildren(x)]) {
      this.walk(child, bound, indices, around, always, mixed)
    }
  }

  private param(
    param: string,
    around: Around,
    always: ReadonlySet<string>,
    mixed: ReadonlySet<string>,
  ): void {
    const common = this.out.always.get(param)
    if (common === undefined) this.out.always.set(param, new Set(always))
    else for (const loop of common) if (!always.has(loop)) common.delete(loop)
    let lands = this.out.params.get(param)
    if (lands === undefined) this.out.params.set(param, (lands = new Map()))
    for (const [loop, origin] of around) {
      if (mixed.has(param) && loop === this.params.get(param)) continue
      if (!lands.has(loop)) lands.set(loop, origin ?? { definition: this.definition, param })
    }
  }

  /** Record a read of `name`, which is no parameter of the body. */
  private name(name: string, bound: ReadonlySet<string>, around: Around): void {
    if (bound.has(name)) return
    this.out.names.add(name)
    const origin = around.get(name)
    if (origin !== undefined) this.capture(name, origin)
  }

  private capture(name: string, origin: Origin): void {
    if (!this.out.captured.has(name)) this.out.captured.set(name, origin)
  }

  private call(
    x: Record<string, unknown>,
    bound: ReadonlySet<string>,
    indices: ReadonlySet<string>,
    around: Around,
    always: ReadonlySet<string>,
    mixed: ReadonlySet<string>,
  ): void {
    const callee = this.args.callee(x, this.params)
    for (const name of callee.names) this.name(name, bound, around)
    for (const [name, origin] of callee.captured) this.capture(name, origin)
    for (const [param, given] of Object.entries(isObject(x.bindings) ? x.bindings : {})) {
      if (typeof given === 'string' && callee.loopParams.has(param) && this.params.has(given)) {
        this.out.loopParams.add(given)
      }
      const lands = callee.params.get(param)
      // The expansion does not hold an argument the called body does not read.
      if (lands === undefined) continue
      const named = this.args.loopsNamedBy(x, param, this.params)
      const certain = callee.always.get(param) ?? NO_LOOPS
      const resolved = (v: string) => this.params.get(v) ?? v
      const inner = new Set(indices)
      // Mixed reads survive outside the named loop, exempt from that loop alone.
      const exempt = new Set([...mixed].filter((v) => !lands.has(resolved(v))))
      for (const v of named) {
        if (certain.has(resolved(v))) inner.add(v)
        else if (!around.has(resolved(v)) || mixed.has(v)) exempt.add(v)
      }
      this.walk(
        given,
        bound,
        inner,
        new Map([...lands, ...around]),
        new Set([...always, ...certain]),
        exempt,
      )
    }
  }
}
