import { createSignal, onCleanup, onSettled, untrack } from 'solid-js'
import { type RowsPage, type RowsRequest, readRows } from './api'

export type RowsSort = NonNullable<RowsRequest['sort']>

/** Where a page starts: its marker, and how many rows are before it. */
interface Start {
  cursor: string | null
  before: number
}

export interface RowsState {
  loading: boolean
  error?: unknown
  /** The page on screen. While the next one is read, it is the one before. */
  shown?: { page: RowsPage; before: number } | undefined
}

const FIRST: Start = { cursor: null, before: 0 }

/**
 * The pages of one table. A table has its own instance, so rows of one table are never shown for
 * another one.
 */
export function createRows(projectId: string, sourceId: string, tableId: string) {
  const [sort, setSort] = createSignal<RowsSort | null>(null)
  const [starts, setStarts] = createSignal<Start[]>([FIRST])
  const [state, setState] = createSignal<RowsState>({ loading: true })
  let controller: AbortController | undefined
  onCleanup(() => controller?.abort())

  const load = async (start: Start, order: RowsSort | null) => {
    controller?.abort()
    const mine = new AbortController()
    controller = mine
    setState((last) => ({ loading: true, shown: last.shown }))
    try {
      const body = { sort: order, cursor: start.cursor }
      const page = await readRows(projectId, sourceId, tableId, body, mine.signal)
      if (!mine.signal.aborted) {
        setState({ loading: false, shown: { page, before: start.before } })
      }
    } catch (error) {
      if (!mine.signal.aborted) setState({ loading: false, error })
    }
  }

  onSettled(() => void load(FIRST, null))

  const current = () => starts().at(-1) ?? FIRST
  const go = (next: Start[], order = untrack(sort)) => {
    setStarts(next)
    void load(next.at(-1) ?? FIRST, order)
  }

  return {
    sort,
    state,
    pageNumber: () => starts().length,
    next: () => {
      const { loading, shown } = untrack(state)
      if (loading || !shown?.page.next) return
      const before = shown.before + shown.page.rows.length
      go([...untrack(starts), { cursor: shown.page.next, before }])
    },
    previous: () => go(untrack(starts).slice(0, -1)),
    first: () => go([FIRST]),
    retry: () => void load(untrack(current), untrack(sort)),
    sortBy: (order: RowsSort | null) => {
      setSort(order)
      go([FIRST], order)
    },
  }
}
