import { describe, expect, it } from 'vitest'
// @ts-expect-error ESM script without .d.ts
import { checkDesignTokens, findViolations } from './check-design-tokens.mjs'

const broken = (line: string, path = 'src/features/demo/Demo.tsx') =>
  findViolations(path, line) as string[]

describe('check-design-tokens', () => {
  it.each([
    '.a { box-shadow: 0 1px 2px var(--d2d-border); }',
    "el.style.boxShadow = 'none'",
    '<div class="shadow" />',
    '<div class="p-2 shadow-md" />',
    '<div class="hover:shadow-[0_0_2px]" />',
    '<div class="ring-2" />',
    '<div class="inset-shadow-sm" />',
    '<div class="drop-shadow-lg" />',
    '.a { filter: drop-shadow(0 0 2px var(--d2d-border)); }',
  ])('rejects the shadow in %s', (line) => {
    expect(broken(line)).not.toEqual([])
  })

  it.each([
    '<div style={{ color: "#ff0000" }} />',
    '.a { background: rgb(0 0 0); }',
    '.a { border: 1px solid red; }',
    "const style = { 'background-color': 'white' }",
    '<div class="bg-[orange]" />',
    '<div class="text-white" />',
    '<div class="hover:bg-gray-100" />',
  ])('rejects the colour in %s', (line) => {
    expect(broken(line)).not.toEqual([])
  })

  it.each([
    '<div class="rounded-lg" />',
    '<div class="rounded" />',
    '<div class="rounded-t-md" />',
    '.a { border-radius: 8px; }',
  ])('rejects the radius in %s', (line) => {
    expect(broken(line)).not.toEqual([])
  })

  it('accepts token classes, small radii and comments', () => {
    const code = [
      '<div class="rounded-sm border border-border bg-surface text-text outline-focus-ring" />',
      '.a { border-radius: 2px; color: var(--color-text); white-space: nowrap; }',
      '// A shadow would be #000000.',
      '/* box-shadow: none */',
    ].join('\n')
    expect(broken(code)).toEqual([])
    expect(broken('--d2d-bg: #ffffff;', 'src/styles/tokens.css')).toEqual([])
  })

  it('passes on the web app', () => {
    expect(checkDesignTokens()).toEqual([])
  })
})
