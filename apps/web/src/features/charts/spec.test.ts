import { describe, expect, it } from 'vitest'
import {
  buildEChartsOption,
  formatCellValue,
  type QueryColumnDto,
  readChartThemeColors,
} from './spec'

const col = (name: string, canonical_type: QueryColumnDto['canonical_type']): QueryColumnDto => ({
  name,
  data_type: canonical_type,
  canonical_type,
  precision: null,
  scale: null,
})

describe('buildEChartsOption', () => {
  it('keeps one label per row when x repeats without a series column', () => {
    const rows = [
      ['Jan', 'N', 1],
      ['Jan', 'S', 2],
      ['Feb', 'N', 3],
      ['Feb', 'S', 4],
    ]
    const option = buildEChartsOption(
      { kind: 'bar', x: 'month', y: ['rev'] },
      [col('month', 'text'), col('region', 'text'), col('rev', 'int64')],
      rows,
      readChartThemeColors(),
    )
    expect((option.xAxis as { data: string[] }).data).toEqual(['Jan', 'Jan', 'Feb', 'Feb'])
  })
})

describe('formatCellValue', () => {
  it('does not group years and formats decimals that arrive as text', () => {
    expect(formatCellValue(2024)).toBe('2024')
    expect(formatCellValue('1234.50', 'currency')).toBe(formatCellValue(1234.5, 'currency'))
    expect(formatCellValue('0.25', 'percent')).toBe(formatCellValue(0.25, 'percent'))
  })
})
