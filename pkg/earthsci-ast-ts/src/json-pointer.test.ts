import { describe, expect, it } from 'vitest'
import { pointerToken, qualifiedName, qualify } from './json-pointer.js'

describe('qualifiedName (CONFORMANCE_SPEC §7.2)', () => {
  it.each([
    ['/models/M/equations/0/rhs', 'x', 'M.x'],
    ['/reaction_systems/R/reactions/0/rate', 'k', 'R.k'],
    ['/models/A/subsystems/B/subsystems/C/variables/x/ub', 'x', 'A.B.C.x'],
    ['/models/M', 'x', 'M.x'],
    // Written from the component's own path already.
    ['/models/M/equations/0/lhs', 'M.sub.k', 'M.sub.k'],
    ['/models/M/equations/0/lhs', 'sub.k', 'M.sub.k'],
    // A pointer into no component leaves the name as written.
    ['/coupling/0/transform', 'x', 'x'],
    ['', 'x', 'x'],
  ])('%s: %s -> %s', (pointer, name, expected) => {
    expect(qualifiedName(pointer, name)).toBe(expected)
  })

  it('decodes escaped component keys', () => {
    expect(qualifiedName(`/models/${pointerToken('a/b~1')}/variables/x`, 'x')).toBe('a/b~1.x')
  })

  it('leaves a name with no component, or no name, alone', () => {
    expect(qualify('', 'x')).toBe('x')
    expect(qualify('M', '')).toBe('')
  })
})
