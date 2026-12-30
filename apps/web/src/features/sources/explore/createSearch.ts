import { createSignal, onCleanup } from 'solid-js'
import { type CatalogSearch, searchCatalog } from './api'

const WAIT_MS = 250

export type SearchState =
  | { status: 'off' }
  | { status: 'searching' }
  | { status: 'error'; error: unknown }
  | { status: 'ready'; result: CatalogSearch }

/** Searches the catalog on the server, after the typing has stopped. */
export function createSearch(projectId: string) {
  const [text, setText] = createSignal('')
  const [state, setState] = createSignal<SearchState>({ status: 'off' })
  let timer: ReturnType<typeof setTimeout> | undefined
  let controller: AbortController | undefined

  const stop = () => {
    clearTimeout(timer)
    controller?.abort()
  }
  onCleanup(stop)

  const run = async (search: string) => {
    const mine = new AbortController()
    controller = mine
    try {
      const result = await searchCatalog(projectId, search, mine.signal)
      if (!mine.signal.aborted) setState({ status: 'ready', result })
    } catch (error) {
      if (!mine.signal.aborted) setState({ status: 'error', error })
    }
  }

  const change = (value: string, wait = WAIT_MS) => {
    stop()
    setText(value)
    const search = value.trim()
    if (!search) {
      setState({ status: 'off' })
      return
    }
    setState({ status: 'searching' })
    timer = setTimeout(() => void run(search), wait)
  }

  return { text, state, change, retry: (value: string) => change(value, 0) }
}
