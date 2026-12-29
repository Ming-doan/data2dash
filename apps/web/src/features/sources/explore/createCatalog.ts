import { createEffect, createSignal, onSettled, untrack } from 'solid-js'
import { translateApiError } from '../../../api/errors'
import { useLiveSocket } from '../../../api/wsContext'
import { useI18n } from '../../../i18n/context'
import { listSources, type Source } from '../api'
import { listColumns, listSchemas, listTables } from './api'
import { type Children, isUnnamed, type Loaded, parseNodeId } from './catalogNodes'

/** The sources of a project and what was opened in them. Children are read when opened. */
export function createCatalog(projectId: string) {
  const { t } = useI18n()
  const socket = useLiveSocket()
  const [sources, setSources] = createSignal<Source[]>()
  const [error, setError] = createSignal<unknown>()
  const [loaded, setLoaded] = createSignal<ReadonlyMap<string, Loaded<Children>>>(new Map())
  const [expanded, setExpanded] = createSignal<ReadonlySet<string>>(new Set())
  const running = new Map<string, symbol>()

  const put = (id: string, state: Loaded<Children>) => {
    setLoaded((all) => new Map(all).set(id, state))
  }

  const readChildren = async (id: string): Promise<Children> => {
    const { kind, sourceId, id: own } = parseNodeId(id)
    if (kind === 'schema') {
      return { kind: 'tables', tables: await listTables(projectId, sourceId, own) }
    }
    if (kind === 'table') {
      return { kind: 'columns', columns: await listColumns(projectId, sourceId, own) }
    }
    const schemas = await listSchemas(projectId, sourceId)
    const [only] = schemas
    const tables =
      only && isUnnamed(schemas) ? await listTables(projectId, sourceId, only.id) : undefined
    return { kind: 'schemas', schemas, tables }
  }

  /** `quiet` keeps the old children in view while they are read again. */
  const load = async (id: string, quiet = false) => {
    const ticket = Symbol()
    running.set(id, ticket)
    if (!quiet) put(id, { status: 'loading' })
    try {
      const data = await readChildren(id)
      if (running.get(id) === ticket) put(id, { status: 'ready', data })
    } catch (failure) {
      if (running.get(id) === ticket) {
        put(id, { status: 'error', message: translateApiError(t, failure) })
      }
    }
  }

  const setOpen = (id: string, open: boolean) => {
    setExpanded((all) => {
      const next = new Set(all)
      if (open) next.add(id)
      else next.delete(id)
      return next
    })
    const state = untrack(loaded).get(id)
    if (open && (!state || state.status === 'error')) void load(id)
  }

  const read = async () => {
    try {
      setSources(await listSources(projectId))
      setError(undefined)
    } catch (failure) {
      setError(() => failure)
    }
  }

  /** After the runner has read a source again: what is closed is forgotten. */
  const readAgain = () => {
    void read()
    const open = untrack(expanded)
    setLoaded((all) => new Map([...all].filter(([id]) => open.has(id))))
    for (const id of open) void load(id, true)
  }

  createEffect(
    () => socket.state() === 'connected',
    () => void read(),
  )
  onSettled(() =>
    socket.subscribe((message) => {
      if (message.type === 'source_discovery' && message.project_id === projectId) readAgain()
    }),
  )

  return { sources, error, read, loaded, expanded, setOpen, load }
}
