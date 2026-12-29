import { apiClient, throwApiError } from '../../api/client'
import { ApiRequestError } from '../../api/errors'
import type { components } from '../../api/schema.d'

export type FileState = components['schemas']['FileState']

export interface UploadOptions {
  signal?: AbortSignal | undefined
  onProgress?: (storedBytes: number, totalBytes: number) => void
  /** The runner has a file now, which can be removed when the upload is cancelled. */
  onCreated?: (fileId: string) => void
  /** Waits before a piece is sent again. */
  delay?: (milliseconds: number) => Promise<void>
}

const ATTEMPTS = 4
const RETRY_STATUS = new Set([429, 502, 503, 504])

const wait = (milliseconds: number) =>
  new Promise<void>((resolve) => setTimeout(resolve, milliseconds))

async function sha256(bytes: ArrayBuffer): Promise<string> {
  const digest = new Uint8Array(await crypto.subtle.digest('SHA-256', bytes))
  return Array.from(digest, (byte) => byte.toString(16).padStart(2, '0')).join('')
}

/** A network failure, a busy server or a damaged piece can pass. */
function mayRetry(error: unknown): boolean {
  if (error instanceof TypeError) return true
  if (!(error instanceof ApiRequestError)) return false
  return RETRY_STATUS.has(error.status) || error.code === 'piece_checksum_mismatch'
}

async function putPiece(
  path: { project_id: string; file_id: string; index: number },
  bytes: ArrayBuffer,
  checksum: string,
  signal: AbortSignal | undefined,
): Promise<void> {
  const { error, response } = await apiClient.PUT(
    '/api/v1/projects/{project_id}/files/{file_id}/pieces/{index}',
    {
      params: { path, header: { 'x-piece-sha256': checksum } },
      // The types describe bytes as numbers. The body goes out as it is.
      body: bytes as unknown as number[],
      bodySerializer: () => bytes,
      headers: { 'Content-Type': 'application/octet-stream' },
      signal: signal ?? null,
    },
  )
  if (!response.ok) throwApiError(response.status, error)
}

/**
 * Sends a file to the runner of the project, piece by piece. Calling it again with the same file
 * continues an upload that was cut.
 */
export async function uploadFile(
  projectId: string,
  file: File,
  options: UploadOptions = {},
): Promise<FileState> {
  const { signal, onProgress, onCreated, delay = wait } = options
  const { data, error, response } = await apiClient.POST('/api/v1/projects/{project_id}/files', {
    params: { path: { project_id: projectId } },
    body: { name: file.name, size: file.size },
    signal: signal ?? null,
  })
  if (!data) throwApiError(response.status, error)
  onCreated?.(data.file_id)

  const stored = new Map(data.pieces.map((piece) => [piece.index, piece.sha256]))
  const count = Math.ceil(file.size / data.piece_bytes)
  let done = 0
  for (let index = 0; index < count; index += 1) {
    signal?.throwIfAborted()
    const start = index * data.piece_bytes
    const bytes = await file.slice(start, start + data.piece_bytes).arrayBuffer()
    const checksum = await sha256(bytes)
    if (stored.get(index) !== checksum) {
      const path = { project_id: projectId, file_id: data.file_id, index }
      for (let attempt = 1; ; attempt += 1) {
        try {
          await putPiece(path, bytes, checksum, signal)
          break
        } catch (failure) {
          if (attempt >= ATTEMPTS || signal?.aborted || !mayRetry(failure)) throw failure
          await delay(1000 * 2 ** (attempt - 1))
        }
      }
    }
    done += bytes.byteLength
    onProgress?.(done, file.size)
  }

  const finished = await apiClient.GET('/api/v1/projects/{project_id}/files/{file_id}', {
    params: { path: { project_id: projectId, file_id: data.file_id } },
    signal: signal ?? null,
  })
  if (!finished.data) throwApiError(finished.response.status, finished.error)
  return finished.data
}
