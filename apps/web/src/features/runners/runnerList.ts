import { type Accessor, createEffect, createSignal, onSettled } from 'solid-js'
import { useLiveSocket } from '../../api/wsContext'
import { projectsRevision } from '../projects/projectEvents'
import { listRunners, type Runner } from './api'

export interface RunnerList {
  /** Nothing until the first answer. */
  runners: Accessor<Runner[] | undefined>
  error: Accessor<unknown>
  reload: () => Promise<void>
}

/**
 * The runners of the account, kept current by the websocket: read again when a runner comes or
 * goes, when the socket is back after a break, and when a project changes.
 */
export function createRunnerList(enabled: () => boolean = () => true): RunnerList {
  const socket = useLiveSocket()
  const [runners, setRunners] = createSignal<Runner[] | undefined>(undefined)
  const [error, setError] = createSignal<unknown>(undefined)
  // Answers can come back in another order. Only the newest one counts.
  let newest = 0

  const reload = async () => {
    const request = ++newest
    try {
      const rows = await listRunners()
      if (request !== newest) return
      setRunners(rows)
      setError(undefined)
    } catch (err) {
      if (request === newest) setError(() => err)
    }
  }

  createEffect(
    () => ({
      on: enabled(),
      connected: socket.state() === 'connected',
      revision: projectsRevision(),
    }),
    ({ on }) => {
      if (on) void reload()
    },
  )

  onSettled(() =>
    socket.subscribe((message) => {
      if (message.type === 'runner_status' && enabled()) void reload()
    }),
  )

  return { runners, error, reload }
}
