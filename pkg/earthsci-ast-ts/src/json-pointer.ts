/** Escape one JSON Pointer reference token (RFC 6901). */
export function pointerToken(key: string): string {
  return key.replace(/~/g, '~0').replace(/\//g, '~1')
}

/** Undo {@link pointerToken}. */
function unescapeToken(token: string): string {
  return token.replace(/~1/g, '/').replace(/~0/g, '~')
}

/**
 * `name` as a message writes it (CONFORMANCE_SPEC §7.2): prefixed with the
 * dotted component path `component`, unless it is already written from that
 * path. Unchanged when there is no component.
 */
export function qualify(component: string, name: string): string {
  return component === '' || name === '' || name.startsWith(`${component}.`)
    ? name
    : `${component}.${name}`
}

/**
 * The dotted path of the component `pointer` lies in:
 * `/models/A/subsystems/B/equations/0/rhs` is in `A.B`. Empty for a pointer
 * into no component (`/coupling/0/transform`).
 */
export function componentOf(pointer: string): string {
  const [, section, root, ...rest] = pointer.split('/')
  if ((section !== 'models' && section !== 'reaction_systems') || root === undefined) return ''
  const component = [root]
  for (let i = 0; rest[i] === 'subsystems' && i + 1 < rest.length; i += 2) {
    component.push(rest[i + 1]!)
  }
  return component.map(unescapeToken).join('.')
}

/**
 * {@link qualify} by the component a structural error's `pointer` lies in. A
 * reference that may be dotted goes through `qualifiedReference`
 * (validate/expr-utils.ts), which decides by its first segment.
 */
export function qualifiedName(pointer: string, name: string): string {
  return qualify(componentOf(pointer), name)
}
