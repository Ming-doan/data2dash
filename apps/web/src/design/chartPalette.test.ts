import { describe, expect, it } from 'vitest'
import tokensCss from '../styles/tokens.css?raw'
import { CHART_COLOR_COUNT, chartColorVar } from './chartPalette'

function themeTokens(theme: 'light' | 'dark'): (name: string) => string {
  const block = tokensCss.split(`:root[data-theme="${theme}"] {`)[1]?.split('}')[0] ?? ''
  return (name) => {
    const value = block.match(new RegExp(`--d2d-${name}: (#[0-9a-f]{6});`))?.[1]
    if (!value) throw new Error(`Token --d2d-${name} is missing in the ${theme} theme`)
    return value
  }
}

const THEMES = ['light', 'dark'] as const

function palette(theme: 'light' | 'dark'): string[] {
  const token = themeTokens(theme)
  return Array.from({ length: CHART_COLOR_COUNT }, (_, index) => token(`chart-${index + 1}`))
}

type CvdMode = 'normal' | 'protanopia' | 'deuteranopia' | 'tritanopia'

const CVD_MATRICES: Record<CvdMode, readonly number[]> = {
  normal: [1, 0, 0, 0, 1, 0, 0, 0, 1],
  protanopia: [
    0.152286, 1.052583, -0.204868, 0.114503, 0.786281, 0.099216, -0.003882, -0.048116, 1.051998,
  ],
  deuteranopia: [
    0.367322, 0.860646, -0.227968, 0.280085, 0.672501, 0.047413, -0.01182, 0.04294, 0.968881,
  ],
  tritanopia: [
    1.255528, -0.076749, -0.178779, -0.078411, 0.930809, 0.147602, 0.004733, 0.691367, 0.3039,
  ],
}

function hexToRgb(hex: string): [number, number, number] {
  const n = Number.parseInt(hex.slice(1), 16)
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255]
}

function srgbToLinear(channel: number): number {
  const v = channel / 255
  return v <= 0.04045 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4
}

function relativeLuminance(hex: string): number {
  const [r, g, b] = hexToRgb(hex).map(srgbToLinear) as [number, number, number]
  return 0.2126 * r + 0.7152 * g + 0.0722 * b
}

function contrastRatio(a: string, b: string): number {
  const l1 = relativeLuminance(a)
  const l2 = relativeLuminance(b)
  return (Math.max(l1, l2) + 0.05) / (Math.min(l1, l2) + 0.05)
}

function simulateCvdLinear(hex: string, mode: CvdMode): [number, number, number] {
  const [r, g, b] = hexToRgb(hex).map(srgbToLinear) as [number, number, number]
  const m = CVD_MATRICES[mode]
  const clamp = (v: number) => Math.max(0, Math.min(1, v))
  return [
    clamp((m[0] ?? 0) * r + (m[1] ?? 0) * g + (m[2] ?? 0) * b),
    clamp((m[3] ?? 0) * r + (m[4] ?? 0) * g + (m[5] ?? 0) * b),
    clamp((m[6] ?? 0) * r + (m[7] ?? 0) * g + (m[8] ?? 0) * b),
  ]
}

function linearRgbToLab([r, g, b]: [number, number, number]): [number, number, number] {
  const x = (0.4124564 * r + 0.3575761 * g + 0.1804375 * b) / 0.95047
  const y = (0.2126729 * r + 0.7151522 * g + 0.072175 * b) / 1.0
  const z = (0.0193339 * r + 0.119192 * g + 0.9503041 * b) / 1.08883
  const f = (t: number) => (t > 0.008856 ? Math.cbrt(t) : 7.787 * t + 16 / 116)
  return [116 * f(y) - 16, 500 * (f(x) - f(y)), 200 * (f(y) - f(z))]
}

function ciede2000(
  [l1, a1, b1]: [number, number, number],
  [l2, a2, b2]: [number, number, number],
): number {
  const rad = Math.PI / 180
  const deg = 180 / Math.PI
  const c1 = Math.hypot(a1, b1)
  const c2 = Math.hypot(a2, b2)
  const cBar = (c1 + c2) / 2
  const cBar7 = cBar ** 7
  const g = 0.5 * (1 - Math.sqrt(cBar7 / (cBar7 + 25 ** 7)))
  const a1p = (1 + g) * a1
  const a2p = (1 + g) * a2
  const c1p = Math.hypot(a1p, b1)
  const c2p = Math.hypot(a2p, b2)
  const h1p = c1p === 0 ? 0 : (Math.atan2(b1, a1p) * deg + 360) % 360
  const h2p = c2p === 0 ? 0 : (Math.atan2(b2, a2p) * deg + 360) % 360
  const dLp = l2 - l1
  const dCp = c2p - c1p

  let dhp = 0
  if (c1p * c2p !== 0) {
    if (Math.abs(h2p - h1p) <= 180) dhp = h2p - h1p
    else if (h2p - h1p > 180) dhp = h2p - h1p - 360
    else dhp = h2p - h1p + 360
  }
  const dHp = 2 * Math.sqrt(c1p * c2p) * Math.sin((dhp / 2) * rad)

  const lBarP = (l1 + l2) / 2
  const cBarP = (c1p + c2p) / 2
  let hBarP = h1p + h2p
  if (c1p * c2p !== 0) {
    if (Math.abs(h1p - h2p) <= 180) hBarP = (h1p + h2p) / 2
    else if (h1p + h2p < 360) hBarP = (h1p + h2p + 360) / 2
    else hBarP = (h1p + h2p - 360) / 2
  }

  const t =
    1 -
    0.17 * Math.cos((hBarP - 30) * rad) +
    0.24 * Math.cos(2 * hBarP * rad) +
    0.32 * Math.cos((3 * hBarP + 6) * rad) -
    0.2 * Math.cos((4 * hBarP - 63) * rad)
  const dTheta = 30 * Math.exp(-(((hBarP - 275) / 25) ** 2))
  const cBarP7 = cBarP ** 7
  const rC = 2 * Math.sqrt(cBarP7 / (cBarP7 + 25 ** 7))
  const l50 = (lBarP - 50) ** 2
  const sL = 1 + (0.015 * l50) / Math.sqrt(20 + l50)
  const sC = 1 + 0.045 * cBarP
  const sH = 1 + 0.015 * cBarP * t
  const rT = -Math.sin(2 * dTheta * rad) * rC

  return Math.sqrt(
    (dLp / sL) ** 2 + (dCp / sC) ** 2 + (dHp / sH) ** 2 + rT * (dCp / sC) * (dHp / sH),
  )
}

describe('chart palette', () => {
  it('wraps the series index over the 8 tokens', () => {
    expect(chartColorVar(0)).toBe('var(--d2d-chart-1)')
    expect(chartColorVar(8)).toBe('var(--d2d-chart-1)')
    expect(chartColorVar(-1)).toBe('var(--d2d-chart-8)')
  })

  it.each(THEMES)('has 3:1 contrast on every background in the %s theme', (theme) => {
    const token = themeTokens(theme)
    for (const color of palette(theme)) {
      for (const background of ['bg', 'surface', 'surface-elevated']) {
        expect(contrastRatio(color, token(background)), color).toBeGreaterThanOrEqual(3)
      }
    }
  })

  it.each(THEMES)(
    'keeps every pair apart with and without colour blindness in the %s theme',
    (theme) => {
      for (const mode of Object.keys(CVD_MATRICES) as CvdMode[]) {
        const labs = palette(theme).map((hex) => linearRgbToLab(simulateCvdLinear(hex, mode)))
        for (const [i, a] of labs.entries()) {
          for (const [j, b] of labs.entries()) {
            if (j <= i) continue
            expect(ciede2000(a, b), `${mode} ${i + 1} and ${j + 1}`).toBeGreaterThanOrEqual(8)
          }
        }
      }
    },
  )
})

describe('text colours', () => {
  const PAIRS = [
    ['text', ['bg', 'surface', 'surface-elevated', 'surface-hover', 'accent-subtle']],
    ['text-muted', ['bg', 'surface', 'surface-elevated', 'surface-hover']],
    ['accent-text', ['accent', 'accent-hover', 'accent-active']],
    ['accent-fg', ['bg', 'surface', 'surface-elevated']],
    ['status-ok', ['bg', 'surface', 'status-ok-bg']],
    ['status-warn', ['bg', 'surface', 'status-warn-bg']],
    ['status-err', ['bg', 'surface', 'surface-hover', 'status-err-bg']],
    ['status-info', ['bg', 'surface', 'status-info-bg']],
  ] as const

  it.each(THEMES)('have 4.5:1 contrast in the %s theme', (theme) => {
    const token = themeTokens(theme)
    for (const [foreground, backgrounds] of PAIRS) {
      for (const background of backgrounds) {
        const ratio = contrastRatio(token(foreground), token(background))
        expect(ratio, `${foreground} on ${background}`).toBeGreaterThanOrEqual(4.5)
      }
    }
  })
})
