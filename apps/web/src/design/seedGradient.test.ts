import { describe, expect, it } from 'vitest'
import { seedGradient } from './seedGradient'

describe('seedGradient', () => {
  it('gives the same picture for a seed and another one for another seed', () => {
    expect(seedGradient('revenue-2026')).toBe(seedGradient('revenue-2026'))
    expect(seedGradient('revenue-2026')).not.toBe(seedGradient('cohort-2026'))
  })

  it('uses two different token colours and no outside address', () => {
    for (let seed = 0; seed < 200; seed++) {
      const image = seedGradient(seed)
      const colours = [...image.matchAll(/--d2d-chart-(\d)/g)].map((match) => match[1])
      expect(colours).toHaveLength(2)
      expect(colours[0]).not.toBe(colours[1])
      expect(image).not.toContain('url(')
    }
  })
})
