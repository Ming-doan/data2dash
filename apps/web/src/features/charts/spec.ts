import type { components } from '../../api/schema.d'
import { CHART_COLOR_COUNT } from '../../design/chartPalette'

export type ChartKind = components['schemas']['ChartKind']
export type ChartSpec = components['schemas']['ChartSpec']
export type NumberFormat = components['schemas']['NumberFormat']
export type QueryColumnDto = components['schemas']['QueryColumnDto']

export function isNumericColumn(col: QueryColumnDto | undefined): boolean {
  if (!col) return false
  return (
    col.canonical_type === 'int64' ||
    col.canonical_type === 'uint64' ||
    col.canonical_type === 'float64' ||
    col.canonical_type === 'decimal'
  )
}

export function formatCellValue(value: unknown, format?: NumberFormat | null): string {
  if (value === null || value === undefined) return ''
  // Decimals arrive as text to keep their precision; read them only when a format asks for it.
  const shown = typeof value === 'string' && format ? (toNumeric(value) ?? value) : value
  if (typeof shown === 'number') {
    if (!Number.isFinite(shown)) return String(shown)
    if (format === 'currency') {
      return new Intl.NumberFormat(undefined, {
        style: 'currency',
        currency: 'USD',
        maximumFractionDigits: 2,
      }).format(shown)
    }
    if (format === 'percent') {
      return new Intl.NumberFormat(undefined, {
        style: 'percent',
        maximumFractionDigits: 2,
      }).format(shown)
    }
    return new Intl.NumberFormat(undefined, {
      maximumFractionDigits: 4,
      // Years and short IDs are not written as 2,024.
      useGrouping: 'min2',
    }).format(shown)
  }
  return String(shown)
}

export function toNumeric(value: unknown): number | null {
  if (typeof value === 'number') return Number.isFinite(value) ? value : null
  if (typeof value === 'string' && value.trim() !== '') {
    const parsed = Number(value)
    return Number.isFinite(parsed) ? parsed : null
  }
  return null
}

export interface ChartThemeColors {
  palette: string[]
  textColor: string
  mutedColor: string
  borderColor: string
  surfaceColor: string
}

export function readChartThemeColors(el?: HTMLElement | null): ChartThemeColors {
  if (typeof window === 'undefined' || !window.getComputedStyle) {
    return {
      palette: [],
      textColor: '',
      mutedColor: '',
      borderColor: '',
      surfaceColor: '',
    }
  }
  const style = window.getComputedStyle(el ?? document.documentElement)
  const readVar = (name: string) => style.getPropertyValue(name).trim()
  const palette: string[] = []
  for (let i = 1; i <= CHART_COLOR_COUNT; i++) {
    const color = readVar(`--d2d-chart-${i}`)
    if (color) palette.push(color)
  }
  return {
    palette,
    textColor: readVar('--d2d-text'),
    mutedColor: readVar('--d2d-text-muted'),
    borderColor: readVar('--d2d-border'),
    surfaceColor: readVar('--d2d-surface-elevated'),
  }
}

function colIndexMap(columns: readonly QueryColumnDto[]): Map<string, number> {
  const map = new Map<string, number>()
  columns.forEach((col, index) => {
    map.set(col.name, index)
  })
  return map
}

function resolveXIndex(spec: ChartSpec, idx: Map<string, number>): number {
  if (spec.x && idx.has(spec.x)) return idx.get(spec.x)!
  return 0
}

function resolveYIndices(
  spec: ChartSpec,
  columns: readonly QueryColumnDto[],
  idx: Map<string, number>,
  xIdx: number,
): number[] {
  if (spec.y && spec.y.length > 0) {
    const found = spec.y.map((name) => idx.get(name)).filter((i): i is number => i !== undefined)
    if (found.length > 0) return found
  }
  if (spec.value && idx.has(spec.value)) {
    return [idx.get(spec.value)!]
  }
  const fallback = columns
    .map((col, i) => ({ col, i }))
    .filter(({ i }) => i !== xIdx)
    .map(({ i }) => i)
  return fallback.length > 0 ? [fallback[0]!] : [0]
}

export function buildEChartsOption(
  spec: ChartSpec,
  columns: readonly QueryColumnDto[],
  rows: readonly unknown[][],
  theme: ChartThemeColors,
): Record<string, unknown> {
  const idx = colIndexMap(columns)
  const xIdx = resolveXIndex(spec, idx)
  const yIndices = resolveYIndices(spec, columns, idx, xIdx)
  const baseAxisStyle = {
    axisLine: { lineStyle: { color: theme.borderColor || undefined } },
    axisLabel: { color: theme.mutedColor || undefined },
    splitLine: { lineStyle: { color: theme.borderColor || undefined } },
  }

  const baseOption: Record<string, unknown> = {
    animation: false,
    color: theme.palette.length > 0 ? theme.palette : undefined,
    textStyle: { color: theme.textColor || undefined },
    tooltip: {
      confine: true,
      backgroundColor: theme.surfaceColor || undefined,
      borderColor: theme.borderColor || undefined,
      textStyle: { color: theme.textColor || undefined },
    },
  }

  if (spec.kind === 'pie') {
    const yIdx = yIndices[0] ?? 0
    const data = rows.map((row) => ({
      name: formatCellValue(row[xIdx]),
      value: toNumeric(row[yIdx]) ?? 0,
    }))
    return {
      ...baseOption,
      tooltip: { ...(baseOption.tooltip as object), trigger: 'item' },
      legend: {
        bottom: 0,
        textStyle: { color: theme.mutedColor || undefined },
      },
      series: [
        {
          type: 'pie',
          radius: ['35%', '68%'],
          center: ['50%', '45%'],
          data,
          label: { color: theme.textColor || undefined },
        },
      ],
    }
  }

  if (spec.kind === 'scatter') {
    const yIdx = yIndices[0] ?? 0
    const points = rows
      .map((row) => [toNumeric(row[xIdx]), toNumeric(row[yIdx])])
      .filter((pair): pair is [number, number] => pair[0] !== null && pair[1] !== null)
    return {
      ...baseOption,
      grid: { left: 48, right: 20, top: 24, bottom: 40, containLabel: true },
      tooltip: { ...(baseOption.tooltip as object), trigger: 'item' },
      xAxis: {
        type: 'value',
        name: spec.x_label ?? columns[xIdx]?.name ?? '',
        nameTextStyle: { color: theme.mutedColor || undefined },
        ...baseAxisStyle,
      },
      yAxis: {
        type: 'value',
        name: spec.y_label ?? columns[yIdx]?.name ?? '',
        nameTextStyle: { color: theme.mutedColor || undefined },
        ...baseAxisStyle,
      },
      series: [{ type: 'scatter', data: points }],
    }
  }

  if (spec.kind === 'heatmap') {
    const yIdx = yIndices[0] ?? 0
    const vIdx =
      spec.value && idx.has(spec.value)
        ? idx.get(spec.value)!
        : (yIndices[1] ?? (columns.length > 2 ? 2 : yIdx))
    const xCats = Array.from(new Set(rows.map((r) => formatCellValue(r[xIdx]))))
    const yCats = Array.from(new Set(rows.map((r) => formatCellValue(r[yIdx]))))
    const xPos = new Map(xCats.map((c, i) => [c, i]))
    const yPos = new Map(yCats.map((c, i) => [c, i]))
    let maxVal = 0
    const data = rows.map((r) => {
      const val = toNumeric(r[vIdx]) ?? 0
      if (val > maxVal) maxVal = val
      return [xPos.get(formatCellValue(r[xIdx])) ?? 0, yPos.get(formatCellValue(r[yIdx])) ?? 0, val]
    })
    return {
      ...baseOption,
      grid: { left: 48, right: 24, top: 16, bottom: 48, containLabel: true },
      tooltip: { ...(baseOption.tooltip as object), position: 'top' },
      xAxis: { type: 'category', data: xCats, ...baseAxisStyle },
      yAxis: { type: 'category', data: yCats, ...baseAxisStyle },
      visualMap: {
        min: 0,
        max: maxVal || 1,
        calculable: true,
        orient: 'horizontal',
        left: 'center',
        bottom: 0,
        textStyle: { color: theme.mutedColor || undefined },
      },
      series: [{ type: 'heatmap', data }],
    }
  }

  // line | bar | area
  const isArea = spec.kind === 'area'
  const chartType = spec.kind === 'bar' ? 'bar' : 'line'
  const seriesColIdx = spec.series && idx.has(spec.series) ? idx.get(spec.series)! : null

  const allLabels = rows.map((r) => formatCellValue(r[xIdx]))
  // Without a series column each value stays at its own row, so its label must too.
  const xLabels = seriesColIdx === null ? allLabels : Array.from(new Set(allLabels))
  let series: Record<string, unknown>[] = []

  if (seriesColIdx !== null) {
    const yIdx = yIndices[0] ?? 0
    const groupNames = Array.from(new Set(rows.map((r) => formatCellValue(r[seriesColIdx]))))
    const xLookup = new Map(xLabels.map((label, i) => [label, i]))
    const grouped = new Map<string, (number | null)[]>()
    for (const g of groupNames) {
      grouped.set(g, new Array<number | null>(xLabels.length).fill(null))
    }
    for (const row of rows) {
      const g = formatCellValue(row[seriesColIdx])
      const xi = xLookup.get(formatCellValue(row[xIdx]))
      if (xi !== undefined) {
        grouped.get(g)![xi] = toNumeric(row[yIdx])
      }
    }
    series = groupNames.map((name) => ({
      name,
      type: chartType,
      stack: spec.stacked ? 'total' : undefined,
      areaStyle: isArea ? { opacity: 0.25 } : undefined,
      data: grouped.get(name),
    }))
  } else {
    series = yIndices.map((yIdx) => ({
      name: columns[yIdx]?.name ?? 'value',
      type: chartType,
      stack: spec.stacked ? 'total' : undefined,
      areaStyle: isArea ? { opacity: 0.25 } : undefined,
      data: rows.map((row) => toNumeric(row[yIdx])),
    }))
  }

  return {
    ...baseOption,
    grid: { left: 40, right: 20, top: 24, bottom: series.length > 1 ? 40 : 28, containLabel: true },
    tooltip: { ...(baseOption.tooltip as object), trigger: 'axis' },
    legend:
      series.length > 1
        ? { bottom: 0, textStyle: { color: theme.mutedColor || undefined } }
        : undefined,
    xAxis: {
      type: 'category',
      data: xLabels,
      name: spec.x_label ?? undefined,
      nameTextStyle: { color: theme.mutedColor || undefined },
      ...baseAxisStyle,
    },
    yAxis: {
      type: 'value',
      name: spec.y_label ?? undefined,
      nameTextStyle: { color: theme.mutedColor || undefined },
      ...baseAxisStyle,
    },
    series,
  }
}
