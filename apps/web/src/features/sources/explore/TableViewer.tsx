import { createEffect, createMemo, createSignal, onSettled, Show, untrack } from 'solid-js'
import IconArrowLeft from '~icons/lucide/arrow-left'
import IconChevronLeft from '~icons/lucide/chevron-left'
import IconChevronRight from '~icons/lucide/chevron-right'
import { ApiRequestError, translateApiError } from '../../../api/errors'
import {
  Button,
  EmptyState,
  TABLE_COLUMN_WIDTH_PX,
  TABLE_ROW_HEIGHT_PX,
  Table,
  type TableColumn,
  type TableSort,
} from '../../../components'
import { useI18n } from '../../../i18n/context'
import { type CatalogColumn, type CatalogTable, getTable, listColumns } from './api'
import { CellValue } from './CellValue'
import { copyText, isNumberType } from './cellText'
import { createRows } from './createRows'
import { createRange, createViewport, scrolledTo } from './createViewport'

/** The height of the header of the table, which stays on top of the rows. */
const HEADER_PX = 40

interface Row {
  id: string
  cells: unknown[]
  cut: ReadonlySet<number>
}

/** The rows of one table, a page at a time. */
export function TableViewer(props: {
  projectId: string
  sourceId: string
  tableId: string
  onBack: () => void
}) {
  const { t, locale } = useI18n()
  const ids = untrack(() => [props.projectId, props.sourceId, props.tableId] as const)
  const rows = createRows(...ids)
  const viewport = createViewport()
  const [table, setTable] = createSignal<CatalogTable>()
  const [catalogColumns, setCatalogColumns] = createSignal<CatalogColumn[]>([])

  // Without them the rows still show: only the name and the sorting are missing. The request for
  // the rows says what is wrong.
  onSettled(() => {
    void getTable(...ids).then(setTable, () => undefined)
    void listColumns(...ids).then(setCatalogColumns, () => undefined)
  })

  const shown = () => rows.state().shown
  const data = createMemo<Row[]>(() => {
    const page = shown()?.page
    if (!page) return []
    return page.rows.map((cells, index) => ({
      id: String(index),
      cells,
      cut: new Set(page.cut.filter((cell) => cell.row === index).map((cell) => cell.column)),
    }))
  })

  const columns = createMemo<TableColumn<Row>[]>(() => {
    const indexed = new Set(
      catalogColumns()
        .filter((column) => column.is_indexed)
        .map((column) => column.name),
    )
    return (shown()?.page.columns ?? []).map((column, index) => ({
      id: column.name,
      header: column.name,
      typeLabel: column.data_type,
      sortable: indexed.has(column.name),
      align: isNumberType(column.canonical_type) ? 'right' : 'left',
      accessor: (row) => copyText(row.cells[index]),
      renderCell: (row) => (
        <CellValue
          value={row().cells[index]}
          type={column.canonical_type}
          cut={row().cut.has(index)}
        />
      ),
    }))
  })

  const sort = createMemo<TableSort | null>(() => {
    const order = rows.sort()
    const column = catalogColumns().find((item) => item.id === order?.column_id)
    return order && column ? { columnId: column.name, direction: order.direction } : null
  })
  const sortBy = (next: TableSort | null) => {
    const column = untrack(catalogColumns).find((item) => item.name === next?.columnId)
    rows.sortBy(next && column ? { column_id: column.id, direction: next.direction } : null)
  }

  const rowRange = createRange({
    offset: () => viewport.view().top,
    size: () => viewport.view().height,
    itemSize: TABLE_ROW_HEIGHT_PX,
    count: () => data().length,
    overscan: 6,
  })
  const columnRange = createRange({
    offset: () => viewport.view().left,
    size: () => viewport.view().width,
    itemSize: TABLE_COLUMN_WIDTH_PX,
    count: () => columns().length,
    overscan: 2,
  })
  const scrollToCell = (row: number, column: number) => {
    const element = viewport.element()
    if (!element) return
    element.scrollTop = scrolledTo(
      element.scrollTop,
      element.clientHeight - HEADER_PX,
      row * TABLE_ROW_HEIGHT_PX,
      TABLE_ROW_HEIGHT_PX,
    )
    element.scrollLeft = scrolledTo(
      element.scrollLeft,
      element.clientWidth,
      column * TABLE_COLUMN_WIDTH_PX,
      TABLE_COLUMN_WIDTH_PX,
    )
  }
  // A new page starts at its first row.
  createEffect(
    () => shown()?.before,
    () => {
      const element = viewport.element()
      if (element) element.scrollTop = 0
    },
  )

  const count = (value: number) => value.toLocaleString(locale())
  const position = () => {
    const found = shown()
    if (!found || found.page.rows.length === 0) return ''
    const range = {
      from: count(found.before + 1),
      to: count(found.before + found.page.rows.length),
    }
    const total = found.page.total_rows_estimate
    return total === null || total === undefined
      ? t('explore.rows.position', range)
      : t('explore.rows.positionOf', { ...range, total: count(total) })
  }
  const errorCode = () => {
    const { error } = rows.state()
    return error instanceof ApiRequestError ? error.code : undefined
  }

  return (
    <section class="flex min-w-0 flex-col gap-3 p-4" data-testid="table-viewer">
      <div class="flex flex-wrap items-center gap-2">
        <Button
          variant="secondary"
          size="sm"
          class="md:hidden"
          onClick={() => props.onBack()}
          leadingIcon={<IconArrowLeft class="size-3.5" aria-hidden="true" />}
          data-testid="back-to-tree"
        >
          {t('explore.rows.back')}
        </Button>
        <h2 class="m-0 min-w-0 text-sm font-semibold break-all text-text">
          {table()?.name ?? t('explore.rows.title')}
        </h2>
        <Show when={table()?.schema_name}>
          <span class="font-mono text-xs text-text-muted">{table()?.schema_name}</span>
        </Show>
      </div>

      <Show
        when={rows.state().error}
        fallback={
          <Table
            label={t('explore.rows.label', { name: table()?.name ?? '' })}
            columns={columns()}
            rows={data()}
            getRowId={(row) => row.id}
            sort={sort()}
            onSortChange={sortBy}
            loading={rows.state().loading}
            empty={<EmptyState title={t('explore.rows.empty')} class="border-0" />}
            copyable
            copiedText={(row, column) =>
              row.cut.has(columns().indexOf(column)) ? t('explore.cell.copiedCut') : undefined
            }
            rowRange={rowRange()}
            columnRange={columnRange()}
            onScrollToCell={scrollToCell}
            scrollContainerRef={viewport.ref}
            maxHeight="min(40rem, 70dvh)"
            data-testid="rows-table"
          />
        }
      >
        <div
          role="alert"
          class="flex flex-col items-start gap-3 rounded-sm border border-status-err bg-status-err-bg p-3"
          data-testid="rows-error"
        >
          <p class="m-0 text-sm text-status-err">{translateApiError(t, rows.state().error)}</p>
          <Show when={errorCode() === 'runner_offline'}>
            <p class="m-0 text-sm text-text">{t('explore.rows.offline')}</p>
          </Show>
          <div class="flex flex-wrap gap-2">
            <Button variant="secondary" size="sm" onClick={rows.retry}>
              {t('projects.retry')}
            </Button>
            <Show when={errorCode() === 'sort_not_allowed'}>
              <Button
                variant="secondary"
                size="sm"
                onClick={() => rows.sortBy(null)}
                data-testid="rows-unsorted"
              >
                {t('explore.rows.unsorted')}
              </Button>
            </Show>
            <Show when={rows.pageNumber() > 1}>
              <Button variant="secondary" size="sm" onClick={rows.first}>
                {t('explore.rows.first')}
              </Button>
            </Show>
            <Show
              when={
                errorCode() === 'preview_login_failed' ||
                errorCode() === 'preview_no_right' ||
                errorCode() === 'source_secret_required'
              }
            >
              <Button
                variant="secondary"
                size="sm"
                href={`/projects/${props.projectId}/sources`}
                data-testid="rows-reconnect"
              >
                {t('sources.oauth.reconnect')}
              </Button>
            </Show>
          </div>
        </div>
      </Show>

      <Show when={shown()}>
        {(found) => (
          <div class="flex flex-col gap-2">
            <div class="flex flex-wrap items-center justify-between gap-2">
              <p role="status" class="m-0 text-xs text-text-muted" data-testid="rows-position">
                {position()}
              </p>
              <div class="flex gap-2">
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={rows.state().loading || rows.pageNumber() === 1}
                  onClick={rows.previous}
                  leadingIcon={<IconChevronLeft class="size-3.5" aria-hidden="true" />}
                  data-testid="rows-previous"
                >
                  {t('explore.rows.previous')}
                </Button>
                <Button
                  variant="secondary"
                  size="sm"
                  disabled={rows.state().loading || !found().page.next}
                  onClick={rows.next}
                  leadingIcon={<IconChevronRight class="size-3.5" aria-hidden="true" />}
                  data-testid="rows-next"
                >
                  {t('explore.rows.next')}
                </Button>
              </div>
            </div>
            <Show when={found().page.offset_limit_reached}>
              <p class="m-0 text-xs text-text" data-testid="offset-limit">
                {t('explore.rows.offsetLimit')}
              </p>
            </Show>
            <Show when={found().page.cut.length > 0}>
              <p class="m-0 text-xs text-text-muted">{t('explore.rows.cutNote')}</p>
            </Show>
          </div>
        )}
      </Show>
    </section>
  )
}
