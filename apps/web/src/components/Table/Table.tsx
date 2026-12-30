import type { JSX } from '@solidjs/web'
import { createEffect, createMemo, createSignal, For, Show, untrack } from 'solid-js'
import IconArrowDown from '~icons/lucide/arrow-down'
import IconArrowUp from '~icons/lucide/arrow-up'
import IconArrowUpDown from '~icons/lucide/arrow-up-down'
import IconCheck from '~icons/lucide/check'
import IconCopy from '~icons/lucide/copy'
import { useI18n } from '../../i18n/context'
import { EmptyState } from '../EmptyState/EmptyState'
import { IconButton } from '../IconButton/IconButton'
import { byId } from '../keys'
import { Skeleton } from '../Skeleton/Skeleton'
import { clampRange, type IndexRange } from '../virtual'
import { type CellPosition, nextCell } from './nextCell'

/** Every body row has this height, so a virtualiser can work out positions. */
export const TABLE_ROW_HEIGHT_PX = 36
export const TABLE_COLUMN_WIDTH_PX = 160

export interface TableSort {
  columnId: string
  direction: 'asc' | 'desc'
}

export interface TableColumn<T> {
  id: string
  header: string
  typeLabel?: string | undefined
  sortable?: boolean | undefined
  align?: 'left' | 'right' | undefined
  /** In pixels. Columns grow to fill a wider table. */
  width?: number | undefined
  accessor?: ((row: T) => unknown) | undefined
  /**
   * Called once for each row of the column. New data with the same row ID keeps the element, so
   * read the row through the accessor inside it.
   */
  renderCell?: ((row: () => T, rowIndex: () => number) => JSX.Element) | undefined
}

export interface TableProps<T> {
  /** The accessible name. */
  label: string
  columns: readonly TableColumn<T>[]
  /** All rows, also with a `rowRange`. */
  rows: readonly T[]
  /** The key of a row. Data with the same keys keeps the rows, with their focus. */
  getRowId: (row: T) => string
  sort?: TableSort | null | undefined
  onSortChange?: ((next: TableSort | null) => void) | undefined
  loading?: boolean | undefined
  error?: string | undefined
  empty?: JSX.Element | undefined
  copyable?: boolean | undefined
  onCopyCell?: ((value: string, row: T, column: TableColumn<T>) => void) | undefined
  /** What to say after a copy of this cell, when "Copied" says too little. */
  copiedText?: ((row: T, column: TableColumn<T>) => string | undefined) | undefined
  /** Virtual scrolling: only these rows and columns are in the page. */
  rowRange?: IndexRange | undefined
  columnRange?: IndexRange | undefined
  /** The keyboard moved to a cell outside the ranges. The caller scrolls there. */
  onScrollToCell?: ((rowIndex: number, columnIndex: number) => void) | undefined
  scrollContainerRef?: ((el: HTMLDivElement) => void) | undefined
  maxHeight?: string | undefined
  class?: string | undefined
  'data-testid'?: string | undefined
}

function cellText<T>(row: T, column: TableColumn<T>): string {
  const raw = column.accessor ? column.accessor(row) : (row as Record<string, unknown>)[column.id]
  return raw === null || raw === undefined ? '' : String(raw)
}

const widthOf = <T,>(column: TableColumn<T>) => column.width ?? TABLE_COLUMN_WIDTH_PX
const totalWidth = <T,>(columns: readonly TableColumn<T>[]) =>
  columns.reduce((sum, column) => sum + widthOf(column), 0)
const cellKey = (cell: CellPosition) => `${cell.row}:${cell.column}`

export function Table<T>(props: TableProps<T>) {
  const { t } = useI18n()
  let gridRef: HTMLTableElement | undefined
  let pendingFocus: CellPosition | undefined
  const [active, setActive] = createSignal<CellPosition>({ row: 0, column: 0 })
  const [hovered, setHovered] = createSignal<string>()
  const [focused, setFocused] = createSignal<string>()
  const [copied, setCopied] = createSignal<{ cell: string; text: string }>()

  const rowWindow = createMemo(() => clampRange(props.rows.length, props.rowRange))
  const columnWindow = createMemo(() => clampRange(props.columns.length, props.columnRange))
  const visibleRows = createMemo(() => props.rows.slice(rowWindow().start, rowWindow().end))
  const visibleColumns = createMemo(() =>
    props.columns.slice(columnWindow().start, columnWindow().end),
  )
  const widthBefore = () => totalWidth(props.columns.slice(0, columnWindow().start))
  const widthAfter = () => totalWidth(props.columns.slice(columnWindow().end))

  /** The one cell that the Tab key reaches. It is always a rendered one. */
  const tabStop = createMemo(() => {
    const clamp = (value: number, range: IndexRange) =>
      Math.min(Math.max(value, range.start), range.end - 1)
    return cellKey({
      row: clamp(active().row, rowWindow()),
      column: clamp(active().column, columnWindow()),
    })
  })

  const cellElement = (cell: CellPosition) =>
    gridRef?.querySelector<HTMLElement>(`[data-cell="${cellKey(cell)}"]`)

  createEffect(
    () => [rowWindow(), columnWindow()],
    () => {
      if (!pendingFocus) return
      const element = cellElement(pendingFocus)
      if (element) {
        pendingFocus = undefined
        element.focus()
      }
    },
  )

  const moveTo = (cell: CellPosition) => {
    setActive(cell)
    const element = cellElement(cell)
    if (element) {
      element.focus()
    } else {
      pendingFocus = cell
      props.onScrollToCell?.(cell.row, cell.column)
    }
  }

  const copy = (cell: CellPosition) => {
    const row = props.rows[cell.row]
    const column = props.columns[cell.column]
    if (row === undefined || !column) return
    const value = cellText(row, column)
    const text = props.copiedText?.(row, column) ?? t('ui.copiedCell')
    // There is no clipboard on a plain HTTP address other than localhost.
    navigator.clipboard?.writeText(value).then(
      () => {
        setCopied({ cell: cellKey(cell), text })
        setTimeout(() => setCopied(undefined), 1200)
      },
      () => {},
    )
    props.onCopyCell?.(value, row, column)
  }

  const handleKeyDown = (event: KeyboardEvent, cell: CellPosition) => {
    // A control inside the cell keeps its own keys.
    if (event.target !== event.currentTarget) return
    const command = event.ctrlKey || event.metaKey
    if (props.copyable && (event.key === 'Enter' || (command && event.key === 'c'))) {
      // A selected part of the text is copied by the browser itself.
      if (window.getSelection()?.toString()) return
      event.preventDefault()
      copy(cell)
      return
    }
    const next = nextCell(event.key, command, cell, props.rows.length, props.columns.length)
    if (next) {
      event.preventDefault()
      moveTo(next)
    }
  }

  const toggleSort = (column: TableColumn<T>) => {
    const current = props.sort?.columnId === column.id ? props.sort.direction : undefined
    if (!current) props.onSortChange?.({ columnId: column.id, direction: 'asc' })
    else if (current === 'asc') props.onSortChange?.({ columnId: column.id, direction: 'desc' })
    else props.onSortChange?.(null)
  }

  const headerCell = (column: () => TableColumn<T>, index: () => number) => {
    const direction = () =>
      props.sort?.columnId === column().id ? props.sort.direction : undefined
    const ariaSort = () => {
      if (!column().sortable) return undefined
      if (!direction()) return 'none'
      return direction() === 'asc' ? 'ascending' : 'descending'
    }
    const title = () => (
      <span class="block min-w-0">
        <span class="block truncate">{column().header}</span>
        <Show when={column().typeLabel}>
          <span class="block truncate font-mono text-2xs font-normal uppercase text-text-muted">
            {column().typeLabel}
          </span>
        </Show>
      </span>
    )

    return (
      <th
        scope="col"
        aria-colindex={columnWindow().start + index() + 1}
        aria-sort={ariaSort()}
        class={[
          'sticky top-0 z-10 h-10 border-b border-r border-border bg-surface p-0 text-xs font-semibold text-text',
          column().align === 'right' ? 'text-right' : 'text-left',
        ]}
      >
        <Show when={column().sortable} fallback={<div class="px-3">{title()}</div>}>
          <button
            type="button"
            onClick={() => toggleSort(column())}
            class={[
              'flex h-10 w-full items-center gap-2 px-3 -outline-offset-2 hover:bg-surface-hover',
              column().align === 'right'
                ? 'flex-row-reverse text-right'
                : 'justify-between text-left',
            ]}
          >
            {title()}
            <span class={['shrink-0', direction() ? 'text-accent-fg' : 'text-text-muted']}>
              <Show
                when={direction()}
                fallback={<IconArrowUpDown class="size-3.5" aria-hidden="true" />}
              >
                <Show
                  when={direction() === 'asc'}
                  fallback={<IconArrowDown class="size-3.5" aria-hidden="true" />}
                >
                  <IconArrowUp class="size-3.5" aria-hidden="true" />
                </Show>
              </Show>
            </span>
          </button>
        </Show>
      </th>
    )
  }

  const bodyCell = (row: () => T, column: () => TableColumn<T>, cell: () => CellPosition) => {
    const key = () => cellKey(cell())
    const custom = untrack(() => column().renderCell)
    return (
      <td
        // biome-ignore lint/a11y/noNoninteractiveElementToInteractiveRole: a cell of an ARIA grid is a td.
        role="gridcell"
        data-cell={key()}
        aria-colindex={cell().column + 1}
        tabindex={tabStop() === key() ? 0 : -1}
        onFocus={() => {
          setActive(cell())
          setFocused(key())
        }}
        onPointerEnter={() => setHovered(key())}
        onKeyDown={(event) => handleKeyDown(event, cell())}
        style={{ height: `${TABLE_ROW_HEIGHT_PX}px` }}
        class={[
          'border-b border-r border-border px-3 py-0 font-mono text-xs text-text -outline-offset-2',
          column().align === 'right' ? 'text-right' : 'text-left',
        ]}
      >
        <div class="relative flex h-full min-w-0 items-center">
          <span class="min-w-0 flex-1 truncate">
            {custom ? untrack(() => custom(row, () => cell().row)) : cellText(row(), column())}
          </span>
          <Show when={props.copyable && (hovered() ?? focused()) === key()}>
            <IconButton
              label={copied()?.cell === key() ? (copied()?.text ?? '') : t('ui.copyCell')}
              size="sm"
              tabindex={-1}
              class={column().align === 'right' ? 'absolute left-0' : 'absolute right-0'}
              onClick={() => copy(cell())}
              icon={
                <Show
                  when={copied()?.cell === key()}
                  fallback={<IconCopy class="size-3.5" aria-hidden="true" />}
                >
                  <IconCheck class="size-3.5 text-status-ok" aria-hidden="true" />
                </Show>
              }
            />
          </Show>
        </div>
      </td>
    )
  }

  const spacerCell = (width: number) => (
    <Show when={width > 0}>
      <td aria-hidden="true" class="p-0" />
    </Show>
  )

  const spacerRow = (rows: number) => (
    <Show when={rows > 0}>
      {/* biome-ignore lint/a11y/noAriaHiddenOnFocusable: an empty spacer row has no tabindex. */}
      <tr aria-hidden="true">
        <td class="p-0" style={{ height: `${rows * TABLE_ROW_HEIGHT_PX}px` }} />
      </tr>
    </Show>
  )

  const hasRows = () => props.rows.length > 0
  /** Without rows there is no grid to keep while the caller loads. */
  const waiting = () => Boolean(props.loading) && !hasRows()

  return (
    <div
      class={['w-full min-w-0 overflow-hidden rounded-sm border border-border bg-bg', props.class]}
      data-testid={props['data-testid']}
      aria-busy={props.loading ? 'true' : undefined}
    >
      <Show when={props.error}>
        <div
          role="alert"
          class={[
            'bg-status-err-bg px-3 py-2 text-xs font-medium text-status-err',
            // The frame already draws the line under a message that stands alone.
            hasRows() || props.loading ? 'border-b border-border' : undefined,
          ]}
        >
          {props.error}
        </div>
      </Show>

      <Show
        when={!waiting()}
        fallback={
          <div class="flex flex-col gap-2 p-3">
            <span class="sr-only">{t('ui.loading')}</span>
            <Skeleton variant="rect" height="2rem" />
            <Skeleton variant="text" lines={4} />
          </div>
        }
      >
        <Show
          when={hasRows()}
          fallback={
            <Show when={!props.error}>
              {props.empty ?? <EmptyState title={t('ui.tableEmpty')} class="border-0" />}
            </Show>
          }
        >
          <div
            ref={(el) => props.scrollContainerRef?.(el)}
            style={props.maxHeight ? { 'max-height': props.maxHeight } : undefined}
            // The sticky header must not cover a cell that gets the focus.
            class="w-full overflow-auto scroll-pt-11"
          >
            <table
              ref={(el) => {
                gridRef = el
              }}
              // biome-ignore lint/a11y/noNoninteractiveElementToInteractiveRole: the ARIA grid pattern on a table.
              role="grid"
              aria-label={props.label}
              aria-rowcount={props.rows.length + 1}
              aria-colcount={props.columns.length}
              aria-busy={props.loading ? 'true' : undefined}
              class="min-w-full table-fixed border-separate border-spacing-0 [&>tbody>tr:last-child>td]:border-b-0 [&_tr>:last-child]:border-r-0"
              style={{ width: `${totalWidth(props.columns)}px` }}
              onPointerLeave={() => setHovered(undefined)}
              onFocusOut={(event) => {
                if (!event.currentTarget.contains(event.relatedTarget as Node | null)) {
                  setFocused(undefined)
                }
              }}
            >
              <colgroup>
                <Show when={widthBefore() > 0}>
                  <col style={{ width: `${widthBefore()}px` }} />
                </Show>
                <For each={visibleColumns()} keyed={byId}>
                  {(column) => <col style={{ width: `${widthOf(column())}px` }} />}
                </For>
                <Show when={widthAfter() > 0}>
                  <col style={{ width: `${widthAfter()}px` }} />
                </Show>
              </colgroup>
              <thead>
                <tr aria-rowindex={1}>
                  {spacerCell(widthBefore())}
                  <For each={visibleColumns()} keyed={byId}>
                    {headerCell}
                  </For>
                  {spacerCell(widthAfter())}
                </tr>
              </thead>
              <tbody class={props.loading ? 'opacity-60' : undefined}>
                {spacerRow(rowWindow().start)}
                <For each={visibleRows()} keyed={(row) => props.getRowId(row)}>
                  {(row, index) => {
                    const rowIndex = () => rowWindow().start + index()
                    return (
                      <tr
                        data-row-id={props.getRowId(row())}
                        aria-rowindex={rowIndex() + 2}
                        class="hover:bg-surface"
                      >
                        {spacerCell(widthBefore())}
                        <For each={visibleColumns()} keyed={byId}>
                          {(column, columnIndex) =>
                            bodyCell(row, column, () => ({
                              row: rowIndex(),
                              column: columnWindow().start + columnIndex(),
                            }))
                          }
                        </For>
                        {spacerCell(widthAfter())}
                      </tr>
                    )
                  }}
                </For>
                {spacerRow(props.rows.length - rowWindow().end)}
              </tbody>
            </table>
          </div>
        </Show>
      </Show>
      <span class="sr-only" role="status">
        {copied()?.text ?? ''}
      </span>
    </div>
  )
}
