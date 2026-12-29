import { createContext, createSignal, onCleanup, onSettled, useContext } from 'solid-js'
import { ApiRequestError } from '../../api/errors'
import { useLiveSocket } from '../../api/wsContext'
import { getRunnerAgent, type RunnerAgent } from './agentApi'

/** What is known about the AI program of one runner. Empty while the first answer is awaited. */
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
  refresh: (id: string) => void
  clear: () => void
}

/** The server limits these requests, and each one can take as long as a slow runner. */
const AT_ONCE = 3
const WAIT_SECONDS = 3

function waitAfter(error: ApiRequestError): number {
  const details = error.details as { retry_after_seconds?: number } | null
  return Math.max(1, details?.retry_after_seconds ?? WAIT_SECONDS) * 1000
}

/**
 * One cache of the answers for the whole app, so that each runner is asked once. A runner that
 * connects is asked again.
 */
export function createAgentStore(): AgentStore {
  const socket = useLiveSocket()
  const [entries, setEntries] = createSignal<Record<string, AgentEntry>>({})
  // `stale` is a request whose answer is already too old.
  const pending = new Map<string, 'queued' | 'running' | 'stale'>()
  // When the last good answer came. Nothing for an error.
  const answered = new Map<string, number | undefined>()
  let queue: string[] = []
  let running = 0
  let generation = 0
  let paused: ReturnType<typeof setTimeout> | undefined

  const pump = () => {
    while (paused === undefined && running < AT_ONCE) {
      const id = queue.shift()
      if (id === undefined) return
      void run(id)
    }
  }

  const run = async (id: string) => {
    const started = generation
    pending.set(id, 'running')
    running++
    let entry: AgentEntry
    try {
      entry = { agent: await getRunnerAgent(id) }
    } catch (error) {
      if (error instanceof ApiRequestError && error.code === 'rate_limited') {
        running--
        if (started !== generation) return
        // It says nothing about the runner. Wait, then ask again.
        pending.set(id, 'queued')
        queue.unshift(id)
        paused ??= setTimeout(() => {
          paused = undefined
          pump()
        }, waitAfter(error))
        return
      }
      entry = { error }
    }
    running--
    if (started === generation) {
      const stale = pending.get(id) === 'stale'
      pending.delete(id)
      if (stale) {
        refresh(id)
      } else {
        answered.set(id, entry.agent ? Date.now() : undefined)
        setEntries((all) => ({ ...all, [id]: entry }))
      }
    }
    pump()
  }

  const refresh = (id: string) => {
    const state = pending.get(id)
    if (state !== undefined) {
      if (state === 'running') pending.set(id, 'stale')
      return
    }
    pending.set(id, 'queued')
    queue.push(id)
    setEntries((all) => (all[id]?.error === undefined ? all : { ...all, [id]: {} }))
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

  const stop = () => {
    generation++
    queue = []
    pending.clear()
    answered.clear()
    clearTimeout(paused)
    paused = undefined
  }

  onSettled(() =>
    socket.subscribe((message) => {
      if (message.type === 'runner_status' && message.status === 'online') {
        refresh(message.runner_id)
      }
    }),
  )
  onCleanup(stop)

  return {
    entry: (id) => entries()[id],
    ensure,
    refresh,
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
