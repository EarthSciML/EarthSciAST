/** The cover check over stepped ranges (esm-spec §4.9.4), against enumeration. */
import { describe, expect, it } from 'vitest'
import { checkCover, lhsWrite } from './region-cover.js'
import type { Expression } from './types.js'

const write = (range: number[]) => {
  const lhs = {
    op: 'faq',
    args: [],
    output_idx: ['i'],
    ranges: { i: range },
    expr: { op: 'index', args: ['u', 'i'] },
  } as unknown as Expression
  return lhsWrite(lhs, {})!.region
}

const cover = (ranges: number[][], size?: number) =>
  checkCover(
    ranges.map((range, equation) => ({ equation, region: write(range) })),
    size === undefined ? 0 : 1,
    size === undefined ? undefined : [size],
  )

const indices = ([start, step, stop]: number[]): number[] => {
  const out: number[] = []
  for (let i = start!; step! > 0 ? i <= stop! : i >= stop!; i += step!) out.push(i)
  return out
}

describe('the cover of stepped regions', () => {
  it('agrees with enumerating the elements', () => {
    const ranges: number[][] = []
    for (const start of [1, 2, 3, 6]) {
      for (const step of [1, 2, 3, -2])
        for (const stop of [1, 5, 6]) ranges.push([start, step, stop])
    }
    for (const a of ranges) {
      for (const b of ranges) {
        const finding = cover([a, b], 6)
        const written = [...indices(a), ...indices(b)]
        const exact = written.length === 6 && new Set(written).size === 6
        expect(finding === undefined, JSON.stringify([a, b])).toBe(exact)
        const element = finding?.element[0]
        const times = written.filter((i) => i === element).length
        if (finding?.kind === 'gap') expect(times).toBe(0)
        if (finding?.kind === 'overlap') expect(times).toBe(2)
      }
    }
  })

  it('decides long ranges by arithmetic', () => {
    const size = 3e12
    const thirds = [1, 2, 3].map((k) => [k, 3, size - 3 + k])
    expect(cover(thirds, size)).toBeUndefined()
    expect(cover([...thirds.slice(0, 2), [3, 3, size - 3]], size)).toMatchObject({
      kind: 'gap',
      element: [size],
    })
    expect(cover([...thirds, [size - 1, 1, size - 1]], size)).toMatchObject({
      kind: 'overlap',
      element: [size - 1],
    })
  })

  it('takes the smallest box as the space of an undeclared array', () => {
    expect(cover([[1, 2, 9]])).toMatchObject({ kind: 'gap', element: [2] })
  })
})
