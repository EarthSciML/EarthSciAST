/**
 * The load-time half of variable bounds (esm-spec §6.3.2): the version gates
 * (any bound arrives at esm 2.1.0, a bound in the expression form at 2.7.0),
 * and the floor a resolved document is raised to when a mounted leaf brought
 * bounds into it. The structural rules live in `validate/bounds-checks.ts`.
 *
 * Every function here reads the raw JSON, so it runs before schema validation
 * and sees a `{ ref }` subsystem as the stub it is: a referenced file is held
 * to its own declared version when it is loaded (esm-spec §4.7).
 */

import { pointerToken } from './json-pointer.js'
import { isNumericLiteral } from './numeric-literal.js'
import { ERROR_CODES } from './errors.js'
import { EsmMachineryError } from './lower-expression-templates.js'

function isObject(v: unknown): v is Record<string, unknown> {
  return typeof v === 'object' && v !== null && !Array.isArray(v)
}

/** Whether the document declares an `esm` version below `major.minor`. */
function declaredBelow(view: Record<string, unknown>, major: number, minor: number): boolean {
  const esm = view.esm
  if (typeof esm !== 'string') return false
  const m = /^(\d+)\.(\d+)\.(\d+)$/.exec(esm)
  if (!m) return false
  const declaredMajor = Number(m[1])
  return declaredMajor < major || (declaredMajor === major && Number(m[2]) < minor)
}

/** Which bounds a search counts: every bound, or only the expression form. */
type BoundForm = (bound: unknown) => boolean
const anyBound: BoundForm = () => true
/** The expression form is a JSON object; a number or a name is not (esm-spec §6.3.2). */
const expressionBound: BoundForm = (bound) => isObject(bound) && !isNumericLiteral(bound)

/**
 * The JSON pointer of the first `lb` / `ub` of the given form on a variable of
 * `model` or of one of its inline subsystems, at any depth, in document order
 * (a variable's `lb` before its `ub`, a model's own variables before its
 * subsystems'), or `null` when there is none.
 */
function firstBoundIn(model: unknown, at: string, form: BoundForm): string | null {
  if (!isObject(model)) return null
  if (isObject(model.variables)) {
    for (const [name, variable] of Object.entries(model.variables)) {
      if (!isObject(variable)) continue
      for (const side of ['lb', 'ub']) {
        if (side in variable && form(variable[side]))
          return `${at}/variables/${pointerToken(name)}/${side}`
      }
    }
  }
  if (isObject(model.subsystems)) {
    for (const [name, sub] of Object.entries(model.subsystems)) {
      const hit = firstBoundIn(sub, `${at}/subsystems/${pointerToken(name)}`, form)
      if (hit !== null) return hit
    }
  }
  return null
}

function firstBound(view: Record<string, unknown>, form: BoundForm): string | null {
  if (!isObject(view.models)) return null
  for (const [name, model] of Object.entries(view.models)) {
    const hit = firstBoundIn(model, `/models/${pointerToken(name)}`, form)
    if (hit !== null) return hit
  }
  return null
}

/**
 * Reject `lb` / `ub` on any model variable in a file declaring esm < 2.1.0,
 * and a bound in the expression form in a file declaring esm < 2.7.0, with
 * `variable_bounds_version_too_old`, naming the first such field. Runs on the
 * raw JSON before schema validation, so the author sees the version rather
 * than an unknown-property or wrong-type error.
 */
export function rejectVariableBoundsTooNew(view: unknown): void {
  if (!isObject(view)) return
  if (declaredBelow(view, 2, 1)) {
    const path = firstBound(view, anyBound)
    if (path === null) return
    throw new EsmMachineryError(
      ERROR_CODES.VARIABLE_BOUNDS_VERSION_TOO_OLD,
      `variable bounds (\`lb\` / \`ub\`) require esm >= 2.1.0; file declares ${String(view.esm)}. Offending path: ${path}`,
    )
  }
  if (declaredBelow(view, 2, 7)) {
    const path = firstBound(view, expressionBound)
    if (path === null) return
    throw new EsmMachineryError(
      ERROR_CODES.VARIABLE_BOUNDS_VERSION_TOO_OLD,
      `a variable bound in the expression form requires esm >= 2.7.0 (a number or a variable name needs only 2.1.0); file declares ${String(view.esm)}. Offending path: ${path}`,
    )
  }
}

/**
 * The `esm` a document carrying bounds must declare to read back, or `null`
 * when its declared version already covers them: 2.7.0 for a bound in the
 * expression form, 2.1.0 for any other bound. FLOOR only.
 */
export function variableBoundsVersionFloor(doc: unknown): string | null {
  if (!isObject(doc)) return null
  if (declaredBelow(doc, 2, 7) && firstBound(doc, expressionBound) !== null) return '2.7.0'
  if (declaredBelow(doc, 2, 1) && firstBound(doc, anyBound) !== null) return '2.1.0'
  return null
}

/**
 * Raise a RESOLVED document's declared `esm` to the variable-bounds floor
 * ({@link variableBoundsVersionFloor}) when it carries a bound its declared
 * version does not cover. FLOOR only.
 *
 * The gate reads the file that holds the bound (esm-spec §4.7), so a 2.0.0
 * parent may mount a 2.1.0 leaf that declares one. Once the leaf is inlined the
 * resolved document carries the bound under the parent's version, and
 * `validate()` re-enters the loader with exactly that object; without the floor
 * the gate would refuse a document nobody mis-authored.
 */
export function raiseVariableBoundsVersionFloor(doc: unknown): void {
  const floor = variableBoundsVersionFloor(doc)
  if (floor !== null) (doc as Record<string, unknown>).esm = floor
}
