import { createSignal, onCleanup } from 'solid-js'
import { deleteFile } from '../api'
import { uploadFile } from '../upload'

export const MAX_FILE_BYTES = 200 * 1024 * 1024

export type UploadState =
  | { status: 'idle' }
  | { status: 'uploading'; name: string; stored: number; total: number }
  | { status: 'done'; name: string; fileId: string }
  | { status: 'refused'; reason: 'extension' | 'empty' | 'size' }
  | { status: 'failed'; name: string; error: unknown }

export interface Upload {
  state: () => UploadState
  start: (file: File) => void
  /** Sends the pieces that the runner does not have yet. */
  retry: () => void
  cancel: () => void
}

function refusal(file: File, extensions: readonly string[]) {
  const extension = file.name.split('.').pop()?.toLowerCase() ?? ''
  if (extensions.length > 0 && !extensions.includes(extension)) return 'extension'
  if (file.size === 0) return 'empty'
  if (file.size > MAX_FILE_BYTES) return 'size'
  return undefined
}

/** One file on its way to the runner. It lives longer than the step that shows it. */
export function createUpload(projectId: string, extensions: readonly string[]): Upload {
  const [state, setState] = createSignal<UploadState>({ status: 'idle' })
  let running: AbortController | undefined
  let chosen: File | undefined

  const send = async (file: File) => {
    running?.abort()
    const controller = new AbortController()
    running = controller
    let fileId: string | undefined
    setState({ status: 'uploading', name: file.name, stored: 0, total: file.size })
    try {
      await uploadFile(projectId, file, {
        signal: controller.signal,
        onCreated: (id) => {
          fileId = id
        },
        onProgress: (stored, total) => {
          if (running === controller) {
            setState({ status: 'uploading', name: file.name, stored, total })
          }
        },
      })
      if (running !== controller || fileId === undefined) return
      setState({ status: 'done', name: file.name, fileId })
    } catch (error) {
      if (controller.signal.aborted) {
        // The runner removes an upload that stays unfinished, so a failure here does no harm.
        if (controller.signal.reason === 'cancelled' && fileId !== undefined) {
          await deleteFile(projectId, fileId).catch(() => undefined)
        }
        return
      }
      if (running === controller) setState({ status: 'failed', name: file.name, error })
    }
  }

  onCleanup(() => running?.abort())

  return {
    state,
    start: (file) => {
      const reason = refusal(file, extensions)
      chosen = file
      if (reason) setState({ status: 'refused', reason })
      else void send(file)
    },
    retry: () => {
      if (chosen) void send(chosen)
    },
    cancel: () => {
      running?.abort('cancelled')
      running = undefined
      setState({ status: 'idle' })
    },
  }
}
