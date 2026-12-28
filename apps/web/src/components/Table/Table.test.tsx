import { type JSX, render } from '@solidjs/web'
import { createSignal, flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import { I18nProvider } from '../../i18n/context'
import type { IndexRange } from '../virtual'
import { Table, type TableSort } from './Table'

interface DemoRow {
  name: string
  revenue: string
}

const COLUMNS = [
  { id: 'name', header: 'Name', typeLabel: 'TEXT', sortable: true },
  { id: 'revenue', header: 'Revenue', typeLabel: 'INT64', align: 'right' as const },
]

const rows: DemoRow[] = Array.from({ length: 100 }, (_, index) => ({
  name: `Đơn hàng ${index + 1}`,
  revenue: String(index * 1000),
}))

const rowId = (row: DemoRow) => row.name

function press(element: Element | null | undefined, key: string, init: KeyboardEventInit = {}) {
  element?.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, ...init }))
  flush()
}

function mount(node: () => JSX.Element) {
  const container = document.createElement('div')
  document.body.appendChild(container)
  const dispose = render(() => <I18nProvider>{node()}</I18nProvider>, container)
  flush()
  return {
    container,
    dispose: () => {
      dispose()
      container.remove()
    },
  }
}

describe('Table', () => {
  it('sorts from the header and moves and copies with the keyboard', () => {
    const onCopyCell = vi.fn()
    const [sort, setSort] = createSignal<TableSort | null>(null)
    const view = mount(() => (
      <Table<DemoRow>
        label="Sales"
        rows={rows.slice(0, 3)}
        getRowId={rowId}
        columns={COLUMNS}
        sort={sort()}
        onSortChange={setSort}
        copyable
        onCopyCell={onCopyCell}
      />
    ))

    try {
      const header = view.container.querySelector('th button') as HTMLButtonElement
      header.click()
      flush()
      expect(sort()).toEqual({ columnId: 'name', direction: 'asc' })
      expect(view.container.querySelector('th')?.getAttribute('aria-sort')).toBe('ascending')

      const tabStops = () => view.container.querySelectorAll('td[tabindex="0"]')
      expect(tabStops()).toHaveLength(1)
      ;(tabStops()[0] as HTMLElement).focus()
      press(document.activeElement, 'ArrowDown')
      press(document.activeElement, 'ArrowRight')
      expect(document.activeElement?.textContent).toBe('1000')

      press(document.activeElement, 'Enter')
      expect(onCopyCell).toHaveBeenCalledWith('1000', rows[1], COLUMNS[1])
    } finally {
      view.dispose()
    }
  })

  it('renders only the given range and asks to scroll for a cell outside it', () => {
    const [range, setRange] = createSignal<IndexRange>({ start: 10, end: 13 })
    const onScrollToCell = vi.fn((row: number) => setRange({ start: row - 2, end: row + 1 }))
    const view = mount(() => (
      <Table<DemoRow>
        label="Sales"
        rows={rows}
        getRowId={rowId}
        columns={COLUMNS}
        rowRange={range()}
        onScrollToCell={onScrollToCell}
      />
    ))

    try {
      expect(view.container.querySelector('table')?.getAttribute('aria-rowcount')).toBe('101')
      const dataRows = () => view.container.querySelectorAll('tr[data-row-id]')
      expect(dataRows()).toHaveLength(3)
      expect(dataRows()[0]?.getAttribute('aria-rowindex')).toBe('12')

      ;(view.container.querySelector('td[tabindex="0"]') as HTMLElement).focus()
      press(document.activeElement, 'End', { ctrlKey: true })
      expect(onScrollToCell).toHaveBeenCalledWith(99, 1)
      expect(document.activeElement?.textContent).toBe('99000')
    } finally {
      view.dispose()
    }
  })

  it('shows loading, error and empty states', () => {
    const view = mount(() => (
      <div>
        <Table label="Loading" columns={COLUMNS} rows={[]} getRowId={rowId} loading />
        <Table label="Failed" columns={COLUMNS} rows={[]} getRowId={rowId} error="Runner offline" />
        <Table label="Empty" columns={COLUMNS} rows={[]} getRowId={rowId} />
      </div>
    ))

    try {
      expect(view.container.querySelectorAll('.d2d-pulse').length).toBeGreaterThan(0)
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe('Runner offline')
      expect(view.container.textContent?.match(/No rows match/g)).toHaveLength(1)
    } finally {
      view.dispose()
    }
  })
})
