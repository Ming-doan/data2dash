import {
  createContext,
  createEffect,
  createSignal,
  onCleanup,
  onSettled,
  useContext,
} from 'solid-js'
import { ApiRequestError } from '../../api/errors'
import { useLiveSocket } from '../../api/wsContext'
import { getRunnerAgent, type RateLimit, type RunnerAgent } from './agentApi'

/** What is known about the AI program of one runner. Empty while an answer is awaited. */
export interface AgentEntry {
  agent?: RunnerAgent
  error?: unknown
}

export interface AgentStore {
  entry: (id: string) => AgentEntry | undefined
  /**
   * Asks about a runner that was never asked. With `maxAge`, also again when the answer is older
   * than that or was an error.
   */
  ensure: (id: string, maxAge?: number) => void
  /** Drops the answer and asks again. */
  refresh: (id: string) => void
  /** Drops what is known about a runner that is not connected. */
  forget: (id: string) => void
  clear: () => void
}

/** The server limits these requests, and each one can take as long as a slow runner. */
const AT_ONCE = 3
/** A request that the rate limit refuses is tried this often again, then shown as an error. */
const RETRIES = 3
/** It doubles with each try. A longer wait that the server asks for counts. */
const FIRST_WAIT_SECONDS = 3

function waitBefore(retry: number, error: ApiRequestError): number {
  const asked = (error.details as RateLimit | null)?.retry_after_seconds ?? 0
  return Math.max(asked, FIRST_WAIT_SECONDS * 2 ** (retry - 1)) * 1000
}

/**
 * One cache of the answers for the whole app, so that each runner is asked once. A runner that
 * connects is asked again, and so are all after the socket was away.
 */
export function createAgentStore(): AgentStore {
  const socket = useLiveSocket()
  const [entries, setEntries] = createSignal<Record<string, AgentEntry>>({})
  // `stale` is a request whose answer is already too old.
  const pending = new Map<string, 'queued' | 'running' | 'stale'>()
  // The request under way for each runner. An answer of another one does not count.
  const tickets = new Map<string, symbol>()
  // How often the rate limit refused a runner in a row.
  const refused = new Map<string, number>()
  // When the last good answer came. Nothing for an error.
  const answered = new Map<string, number | undefined>()
  let queue: string[] = []
  let running = 0
  let paused: ReturnType<typeof setTimeout> | undefined

  const pump = () => {
    while (paused === undefined && running < AT_ONCE) {
      const id = queue.shift()
      if (id === undefined) return
      void run(id)
    }
  }

  const run = async (id: string) => {
    const ticket = Symbol()
    tickets.set(id, ticket)
    pending.set(id, 'running')
    running++
    let entry: AgentEntry
    try {
      entry = { agent: await getRunnerAgent(id) }
    } catch (error) {
      entry = { error }
    }
    running--
    if (tickets.get(id) === ticket) settle(id, entry)
    pump()
  }

  const settle = (id: string, entry: AgentEntry) => {
    const stale = pending.get(id) === 'stale'
    pending.delete(id)
    tickets.delete(id)
    if (stale) return refresh(id)

    const { error } = entry
    const retry = (refused.get(id) ?? 0) + 1
    if (error instanceof ApiRequestError && error.status === 429 && retry <= RETRIES) {
      // It says nothing about the runner yet. Wait, then ask again.
      refused.set(id, retry)
      pending.set(id, 'queued')
      queue.unshift(id)
      paused ??= setTimeout(
        () => {
          paused = undefined
          pump()
        },
        waitBefore(retry, error),
      )
      return
    }
    refused.delete(id)
    answered.set(id, entry.agent ? Date.now() : undefined)
    setEntries((all) => ({ ...all, [id]: entry }))
  }

  const refresh = (id: string) => {
    // The old answer must not look current while the new one is awaited.
    setEntries((all) => (all[id] ? { ...all, [id]: {} } : all))
    const state = pending.get(id)
    if (state !== undefined) {
      if (state === 'running') pending.set(id, 'stale')
      return
    }
    refused.delete(id)
    answered.delete(id)
    pending.set(id, 'queued')
    queue.push(id)
    pump()
  }

  const ensure = (id: string, maxAge?: number) => {
    if (pending.has(id)) return
    if (answered.has(id)) {
      const at = answered.get(id)
      if (maxAge === undefined || (at !== undefined && Date.now() - at < maxAge)) return
    }
    refresh(id)
  }

  const forget = (id: string) => {
    queue = queue.filter((queued) => queued !== id)
    for (const known of [pending, tickets, refused, answered]) known.delete(id)
    setEntries((all) => {
      if (!all[id]) return all
      const { [id]: _, ...rest } = all
      return rest
    })
  }

  const stop = () => {
    queue = []
    for (const known of [pending, tickets, refused, answered]) known.clear()
    clearTimeout(paused)
    paused = undefined
  }

  let hasBeenConnected = false
  createEffect(
    () => socket.state() === 'connected',
    (connected) => {
      if (!connected) return
      // Events were missed while the socket was away, so every answer can be old.
      if (hasBeenConnected) {
        for (const id of new Set([...answered.keys(), ...pending.keys()])) refresh(id)
      }
      hasBeenConnected = true
    },
  )
  onSettled(() =>
    socket.subscribe((message) => {
      if (message.type !== 'runner_status') return
      if (message.status === 'online') refresh(message.runner_id)
      else forget(message.runner_id)
    }),
  )
  onCleanup(stop)

  return {
    entry: (id) => entries()[id],
    ensure,
    refresh,
    forget,
    clear: () => {
      stop()
      setEntries({})
    },
  }
}

export const AgentStoreContext = createContext<AgentStore>()

export function useAgentStore(): AgentStore {
  return useContext(AgentStoreContext)
}
