import { createEffect, createMemo, createSignal, onSettled, Show } from 'solid-js'
import IconBarChart2 from '~icons/lucide/bar-chart-2'
import IconChevronLeft from '~icons/lucide/chevron-left'
import IconChevronRight from '~icons/lucide/chevron-right'
import IconTable from '~icons/lucide/table'
import { Button, Table, type TableColumn, type TableSort } from '../../components'
import { useI18n } from '../../i18n/context'
import { type EChartsInstance, loadECharts } from './echartsLoader'
import { NumberCard } from './NumberCard'
import {
  buildEChartsOption,
  type ChartSpec,
  formatCellValue,
  isNumericColumn,
  type QueryColumnDto,
  readChartThemeColors,
} from './spec'

export interface ChartRendererProps {
  spec: ChartSpec
  columns: readonly QueryColumnDto[]
  rows: readonly unknown[][]
  title?: string | null | undefined
  truncated?: boolean | undefined
  rowCount?: number | undefined
  defaultView?: 'chart' | 'table' | undefined
  pageSize?: number | undefined
}

const DEFAULT_PAGE_SIZE = 25

function compareCell(a: unknown, b: unknown): number {
  if (a === b) return 0
  if (a === null || a === undefined) return -1
  if (b === null || b === undefined) return 1
  if (typeof a === 'number' && typeof b === 'number') return a - b
  return String(a).localeCompare(String(b), undefined, { numeric: true })
}

export function ChartRenderer(props: ChartRendererProps) {
  const { t } = useI18n()
  const isTableOnly = () => props.spec.kind === 'table'
  const [view, setView] = createSignal<'chart' | 'table'>(
    isTableOnly() ? 'table' : (props.defaultView ?? 'chart'),
  )
  const [sort, setSort] = createSignal<TableSort | null>(null)
  const [page, setPage] = createSignal(0)
  const [chartState, setChartState] = createSignal<'loading' | 'ready' | 'error'>('loading')

  let containerRef: HTMLDivElement | undefined
  let chartInstance: EChartsInstance | undefined

  const pageSize = () => props.pageSize ?? DEFAULT_PAGE_SIZE

  const displayTitle = () => props.spec.title ?? props.title ?? ''

  const indexedRows = createMemo(() =>
    props.rows.map((row, index) => ({ id: String(index), cells: row })),
  )

  const sortedRows = createMemo(() => {
    const activeSort = sort()
    const base = indexedRows()
    if (!activeSort) return base
    const colIndex = props.columns.findIndex((c) => c.name === activeSort.columnId)
    if (colIndex < 0) return base
    const factor = activeSort.direction === 'asc' ? 1 : -1
    return [...base].sort((a, b) => factor * compareCell(a.cells[colIndex], b.cells[colIndex]))
  })

  const totalPages = createMemo(() => Math.max(1, Math.ceil(sortedRows().length / pageSize())))
  const clampedPage = () => Math.min(page(), totalPages() - 1)
  const pagedRows = createMemo(() => {
    const start = clampedPage() * pageSize()
    return sortedRows().slice(start, start + pageSize())
  })

  const tableColumns = createMemo<TableColumn<{ id: string; cells: unknown[] }>[]>(() =>
    props.columns.map((col, idx) => ({
      id: col.name,
      header: col.name,
      typeLabel: col.data_type,
      sortable: true,
      align: isNumericColumn(col) ? 'right' : 'left',
      accessor: (row) => formatCellValue(row.cells[idx]),
    })),
  )

  const renderChart = async (
    currentView: 'chart' | 'table',
    spec: ChartSpec,
    columns: readonly QueryColumnDto[],
    rows: readonly unknown[][],
  ) => {
    if (currentView !== 'chart' || spec.kind === 'table' || spec.kind === 'number') return
    if (!containerRef || rows.length === 0) return
    setChartState('loading')
    try {
      const echarts = await loadECharts()
      if (!containerRef) return
      if (!chartInstance) {
        chartInstance = echarts.init(containerRef)
      }
      const theme = readChartThemeColors(containerRef)
      const option = buildEChartsOption(spec, columns, rows, theme)
      chartInstance.setOption(option, true)
      setChartState('ready')
    } catch {
      setChartState('error')
    }
  }

  onSettled(() => {
    if (!containerRef || typeof ResizeObserver === 'undefined') return
    const observer = new ResizeObserver(() => {
      chartInstance?.resize()
    })
    observer.observe(containerRef)
    return () => {
      observer.disconnect()
      chartInstance?.dispose()
      chartInstance = undefined
    }
  })

  createEffect(
    () => [view(), props.spec, props.columns, props.rows] as const,
    ([currentView, spec, columns, rows]) => {
      void renderChart(currentView, spec, columns, rows)
    },
  )

  return (
    <div
      class="flex flex-col gap-2 rounded-sm border border-border bg-surface p-3"
      data-testid="chart-renderer"
      data-chart-kind={props.spec.kind}
    >
      <div class="flex flex-wrap items-center justify-between gap-2">
        <div class="min-w-0">
          <Show when={displayTitle()}>
            <h4 class="m-0 text-sm font-semibold text-text break-words">{displayTitle()}</h4>
          </Show>
          <p class="m-0 text-xs text-text-muted">
            {t('charts.rowsCount', { count: props.rowCount ?? props.rows.length })}
            <Show when={props.truncated}>
              {' · '}
              {t('charts.truncated', { count: props.rows.length })}
            </Show>
          </p>
        </div>

        <Show when={!isTableOnly()}>
          <div class="flex items-center gap-1" role="group" aria-label={displayTitle() || t('charts.viewChart')}>
            <Button
              size="sm"
              variant={view() === 'chart' ? 'primary' : 'secondary'}
              leadingIcon={<IconBarChart2 class="size-3.5" aria-hidden="true" />}
              onClick={() => setView('chart')}
              data-testid="chart-toggle-chart"
            >
              {t('charts.viewChart')}
            </Button>
            <Button
              size="sm"
              variant={view() === 'table' ? 'primary' : 'secondary'}
              leadingIcon={<IconTable class="size-3.5" aria-hidden="true" />}
              onClick={() => setView('table')}
              data-testid="chart-toggle-table"
            >
              {t('charts.viewTable')}
            </Button>
          </div>
        </Show>
      </div>

      <Show
        when={view() === 'table' || isTableOnly()}
        fallback={
          <Show
            when={props.rows.length > 0}
            fallback={
              <div class="py-8 text-center text-sm text-text-muted">{t('charts.empty')}</div>
            }
          >
            <Show
              when={props.spec.kind === 'number'}
              fallback={
                <div class="relative min-h-64 w-full">
                  <div
                    ref={containerRef}
                    class="h-64 w-full"
                    data-testid="echarts-container"
                  />
                  <Show when={chartState() === 'loading'}>
                    <div class="absolute inset-0 flex items-center justify-center bg-surface text-xs text-text-muted">
                      {t('charts.loading')}
                    </div>
                  </Show>
                  <Show when={chartState() === 'error'}>
                    <div class="absolute inset-0 flex items-center justify-center bg-surface text-xs text-status-err">
                      {t('charts.error')}
                    </div>
                  </Show>
                </div>
              }
            >
              <NumberCard
                spec={props.spec}
                columns={props.columns}
                rows={props.rows}
                title={props.title}
              />
            </Show>
          </Show>
        }
      >
        <div class="flex flex-col gap-2" data-testid="chart-table-view">
          <Table
            label={displayTitle() || t('charts.viewTable')}
            columns={tableColumns()}
            rows={pagedRows()}
            getRowId={(row) => row.id}
            sort={sort()}
            onSortChange={(next) => {
              setSort(next)
              setPage(0)
            }}
            copyable
            maxHeight="20rem"
          />
          <Show when={totalPages() > 1}>
            <div class="flex items-center justify-between gap-2 text-xs text-text-muted">
              <span>
                {t('charts.page', { current: clampedPage() + 1, total: totalPages() })}
              </span>
              <div class="flex items-center gap-1">
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={clampedPage() === 0}
                  onClick={() => setPage((p) => Math.max(0, p - 1))}
                  leadingIcon={<IconChevronLeft class="size-3.5" aria-hidden="true" />}
                  data-testid="table-prev-page"
                >
                  {t('charts.prevPage')}
                </Button>
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={clampedPage() >= totalPages() - 1}
                  onClick={() => setPage((p) => Math.min(totalPages() - 1, p + 1))}
                  trailingIcon={<IconChevronRight class="size-3.5" aria-hidden="true" />}
                  data-testid="table-next-page"
                >
                  {t('charts.nextPage')}
                </Button>
              </div>
            </div>
          </Show>
        </div>
      </Show>
    </div>
  )
}
