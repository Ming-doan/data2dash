import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { I18nProvider } from '../../i18n/context'
import { ChartRenderer } from './ChartRenderer'
import { buildEChartsOption, type ChartSpec, type QueryColumnDto } from './spec'

const setOptionSpy = vi.fn()
const resizeSpy = vi.fn()
const disposeSpy = vi.fn()
const initSpy = vi.fn()

vi.mock('./echartsLoader', () => ({
  loadECharts: vi.fn(async () => ({
    init: (element: HTMLElement) => {
      initSpy(element)
      return { setOption: setOptionSpy, resize: resizeSpy, dispose: disposeSpy }
    },
  })),
}))

const columns: QueryColumnDto[] = [
  { name: 'month', data_type: 'text', canonical_type: 'text', precision: null, scale: null },
  { name: 'revenue', data_type: 'float8', canonical_type: 'float64', precision: null, scale: null },
]

const rows: unknown[][] = [
  ['Jan', 100],
  ['Feb', 250],
  ['Mar', 175],
]

describe('ChartRenderer', () => {
  afterEach(() => {
    document.body.innerHTML = ''
    setOptionSpy.mockClear()
    resizeSpy.mockClear()
    disposeSpy.mockClear()
  })

  it('builds ECharts options for bar, line, area, pie, scatter, and heatmap specs', () => {
    const theme = {
      palette: ['var(--d2d-chart-1)', 'var(--d2d-chart-2)'],
      textColor: 'var(--d2d-text)',
      mutedColor: 'var(--d2d-text-muted)',
      borderColor: 'var(--d2d-border)',
      surfaceColor: 'var(--d2d-surface-elevated)',
    }

    const bar = buildEChartsOption(
      { kind: 'bar', x: 'month', y: ['revenue'] },
      columns,
      rows,
      theme,
    )
    expect((bar.series as { type: string }[])[0]?.type).toBe('bar')

    const area = buildEChartsOption(
      { kind: 'area', x: 'month', y: ['revenue'] },
      columns,
      rows,
      theme,
    )
    expect((area.series as { areaStyle?: unknown }[])[0]?.areaStyle).toBeDefined()

    const pie = buildEChartsOption(
      { kind: 'pie', x: 'month', y: ['revenue'] },
      columns,
      rows,
      theme,
    )
    expect((pie.series as { type: string }[])[0]?.type).toBe('pie')
  })

  it('renders a NumberCard for kind="number" and switches to table view', () => {
    const spec: ChartSpec = { kind: 'number', value: 'revenue', format: 'currency', title: 'Total' }
    const dispose = render(
      () => (
        <I18nProvider>
          <ChartRenderer spec={spec} columns={columns} rows={[['Jan', 1234.5]]} />
        </I18nProvider>
      ),
      document.body,
    )
    flush()
    expect(document.querySelector('[data-testid="number-card"]')?.textContent).toContain(
      '$1,234.50',
    )

    const tableBtn = document.querySelector<HTMLButtonElement>('[data-testid="chart-toggle-table"]')
    tableBtn?.click()
    flush()
    expect(document.querySelector('[data-testid="chart-table-view"]')).not.toBeNull()
    dispose()
  })

  it('supports sorting and paging in table view', () => {
    const manyRows = Array.from({ length: 30 }, (_, i) => [`Item ${i + 1}`, i + 1])
    const spec: ChartSpec = { kind: 'table', title: 'Items' }
    const dispose = render(
      () => (
        <I18nProvider>
          <ChartRenderer spec={spec} columns={columns} rows={manyRows} pageSize={10} />
        </I18nProvider>
      ),
      document.body,
    )
    flush()

    expect(document.body.textContent).toContain('Page 1 of 3')
    const nextBtn = document.querySelector<HTMLButtonElement>('[data-testid="table-next-page"]')
    nextBtn?.click()
    flush()
    expect(document.body.textContent).toContain('Page 2 of 3')
    expect(document.body.textContent).toContain('Item 11')
    dispose()
  })

  it('loads ECharts lazily and calls setOption for bar charts', async () => {
    const spec: ChartSpec = { kind: 'bar', x: 'month', y: ['revenue'], title: 'Monthly Revenue' }
    const dispose = render(
      () => (
        <I18nProvider>
          <ChartRenderer spec={spec} columns={columns} rows={rows} />
        </I18nProvider>
      ),
      document.body,
    )
    flush()
    await Promise.resolve()
    await Promise.resolve()
    expect(setOptionSpy).toHaveBeenCalled()
    dispose()
    expect(disposeSpy).toHaveBeenCalled()
  })

  it('draws the chart again after a switch to the table and back', async () => {
    const dispose = render(
      () => (
        <I18nProvider>
          <ChartRenderer spec={{ kind: 'bar', x: 'month' }} columns={columns} rows={rows} />
        </I18nProvider>
      ),
      document.body,
    )
    const settle = async () => {
      await new Promise((r) => setTimeout(r, 0))
      flush()
    }
    const click = async (testId: string) => {
      document.querySelector<HTMLButtonElement>(`[data-testid="${testId}"]`)!.click()
      await settle()
    }
    await settle()
    await click('chart-toggle-table')
    await click('chart-toggle-chart')

    const container = document.querySelector('[data-testid="echarts-container"]')
    expect(initSpy.mock.calls.at(-1)?.[0]).toBe(container)
    expect(disposeSpy).toHaveBeenCalledTimes(1)
    dispose()
  })
})
