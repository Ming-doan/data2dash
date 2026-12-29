import { createSignal, onCleanup } from 'solid-js'
import { type FileDetail, getFile, importFile, previewFile, type ReadOptions } from '../api'
import type { FileError } from '../fileErrorText'

const FIRST_PAUSE_MS = 300
const LONGEST_PAUSE_MS = 2_000

export type Reading =
  | { status: 'none' }
  | { status: 'running' }
  | { status: 'done'; file: FileDetail }
  | { status: 'refused'; error: FileError | null | undefined }
  | { status: 'failed'; error: unknown }

/** Previews and imports of one file: asks the runner, then waits until it is done. */
export function createReading(projectId: string) {
  const [state, setState] = createSignal<Reading>({ status: 'none' })
  let running: AbortController | undefined

  const run = async (
    fileId: string,
    until: 'previewed' | 'ready',
    options: ReadOptions,
  ): Promise<FileDetail | undefined> => {
    running?.abort()
    const controller = new AbortController()
    running = controller
    setState({ status: 'running' })
    try {
      if (until === 'previewed') {
        await previewFile(projectId, fileId, options, controller.signal)
      } else {
        await importFile(projectId, fileId, options)
      }
      for (let pause = FIRST_PAUSE_MS; ; pause = Math.min(pause * 1.5, LONGEST_PAUSE_MS)) {
        const file = await getFile(projectId, fileId, controller.signal)
        controller.signal.throwIfAborted()
        if (file.status === 'failed') {
          setState({ status: 'refused', error: file.error })
          return undefined
        }
        if (file.status === until) {
          setState({ status: 'done', file })
          return file
        }
        await new Promise((resolve) => setTimeout(resolve, pause))
        controller.signal.throwIfAborted()
      }
    } catch (error) {
      if (!controller.signal.aborted) setState({ status: 'failed', error })
      return undefined
    }
  }

  const stop = () => {
    running?.abort()
    setState({ status: 'none' })
  }

  onCleanup(() => running?.abort())

  return { state, run, stop }
}
