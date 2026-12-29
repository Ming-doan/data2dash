import { type Accessor, createEffect, createSignal, onSettled } from 'solid-js'
import { useLiveSocket } from '../../api/wsContext'
import { projectsRevision } from '../projects/projectEvents'
import { listRunners, type Runner } from './api'

export interface RunnerList {
  /** Nothing until the first answer. */
  runners: Accessor<Runner[] | undefined>
  /** Why the last read failed. The runners are then the ones from before. */
  error: Accessor<unknown>
  reload: () => Promise<void>
  /** Takes a runner that was just created, so that it is known before the next read. */
  add: (runner: Runner) => void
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

  const add = (runner: Runner) => {
    // A read that is under way does not know this runner.
    newest++
    setRunners((rows) => [...(rows ?? []).filter((row) => row.id !== runner.id), runner])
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
      if (message.type !== 'runner_status' || !enabled()) return
      const { runner_id: id, status } = message
      // The event is newer than the list. It must count also when the next read is slow or fails.
      // A runner that the list has as not paired needs the read, for its keys and its dates.
      if (status !== 'revoked') {
        setRunners((rows) =>
          rows?.map((row) =>
            row.id === id && row.status !== 'not_paired' ? { ...row, status } : row,
          ),
        )
      }
      void reload()
    }),
  )

  return { runners, error, reload, add }
}
