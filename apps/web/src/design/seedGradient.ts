import { CHART_COLOR_COUNT, chartColorVar } from './chartPalette'

function fnv1aHash(input: string): number {
  let hash = 0x811c9dc5
  for (let i = 0; i < input.length; i++) {
    hash ^= input.charCodeAt(i)
    hash = Math.imul(hash, 0x01000193)
  }
  return hash >>> 0
}

/** A CSS `background-image` for a card. The same seed always gives the same picture. */
export function seedGradient(seed: string | number): string {
  const hash = fnv1aHash(String(seed))
  const first = hash % CHART_COLOR_COUNT
  const second = first + 1 + ((hash >>> 8) % (CHART_COLOR_COUNT - 1))
  const angle = 15 + ((hash >>> 16) % 10) * 15
  const stop = 35 + ((hash >>> 24) % 25)
  return `linear-gradient(${angle}deg, ${chartColorVar(first)} 0%, ${chartColorVar(second)} ${stop}%, var(--d2d-surface) 100%)`
}
