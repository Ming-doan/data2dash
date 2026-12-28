import { describe, expect, it } from 'vitest'
import { randomProjectName } from './defaultName'

describe('randomProjectName', () => {
  it('generates Title Case adjective-noun names within 80 characters', () => {
    const names = new Set<string>()
    for (let i = 0; i < 40; i++) {
      const name = randomProjectName()
      expect(name).toMatch(/^[A-Z][a-z]+ [A-Z][a-z]+$/)
      expect(name.length).toBeLessThanOrEqual(80)
      names.add(name)
    }
    expect(names.size).toBeGreaterThan(1)
  })
})
