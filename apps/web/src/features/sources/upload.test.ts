import { afterEach, describe, expect, it, vi } from 'vitest'
import { uploadFile } from './upload'

const PIECE_BYTES = 4
const BASE = '/api/v1/projects/p/files'

interface Sent {
  method: string
  path: string
  checksum: string | null
  body: string
}

async function hex(text: string): Promise<string> {
  const digest = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(text))
  return Array.from(new Uint8Array(digest), (byte) => byte.toString(16).padStart(2, '0')).join('')
}

function state(pieces: { index: number; sha256: string }[]) {
  return {
    file_id: 'f',
    name: 'a.csv',
    format: 'csv',
    size: 10,
    piece_bytes: PIECE_BYTES,
    pieces,
    status: 'uploading',
  }
}

/** Answers like the server. `fail` says which call to `PUT` fails and how. */
function server(stored: { index: number; sha256: string }[], fail: (put: number) => number | null) {
  const sent: Sent[] = []
  let puts = 0
  vi.stubGlobal('fetch', async (request: Request) => {
    const path = new URL(request.url).pathname
    sent.push({
      method: request.method,
      path,
      checksum: request.headers.get('x-piece-sha256'),
      body: await request.clone().text(),
    })
    if (request.method !== 'PUT') return Response.json(state(stored))
    puts += 1
    const status = fail(puts)
    if (status === null) return new Response(null, { status: 204 })
    if (status === 0) throw new TypeError('network')
    const body = { code: 'runner_busy', message_key: 'errors.runner_busy', details: null }
    return Response.json(body, { status })
  })
  return sent
}

const file = () => new File(['0123456789'], 'a.csv')
const noDelay = () => Promise.resolve()

describe('uploadFile', () => {
  afterEach(() => vi.unstubAllGlobals())

  it('sends every piece with its checksum and tells the progress', async () => {
    const sent = server([], () => null)
    const progress: number[] = []
    await uploadFile('p', file(), { onProgress: (done) => progress.push(done) })

    const puts = sent.filter((call) => call.method === 'PUT')
    expect(puts.map((call) => call.path)).toEqual(
      [0, 1, 2].map((index) => `${BASE}/f/pieces/${index}`),
    )
    expect(puts.map((call) => call.body)).toEqual(['0123', '4567', '89'])
    expect(puts[0]?.checksum).toBe(await hex('0123'))
    expect(progress).toEqual([4, 8, 10])
  })

  it('continues a cut upload with the pieces that are missing', async () => {
    const sent = server(
      [
        { index: 0, sha256: await hex('0123') },
        { index: 1, sha256: await hex('other') },
      ],
      () => null,
    )
    await uploadFile('p', file())

    const bodies = sent.filter((call) => call.method === 'PUT').map((call) => call.body)
    expect(bodies).toEqual(['4567', '89'])
  })

  it('sends a piece again after a network failure or a busy server', async () => {
    const sent = server([], (put) => (put === 1 ? 0 : put === 2 ? 503 : null))
    await uploadFile('p', file(), { delay: noDelay })

    const bodies = sent.filter((call) => call.method === 'PUT').map((call) => call.body)
    expect(bodies).toEqual(['0123', '0123', '0123', '4567', '89'])
  })

  it('stops at an error that another attempt cannot help', async () => {
    const sent = server([], () => 404)
    await expect(uploadFile('p', file(), { delay: noDelay })).rejects.toMatchObject({ status: 404 })
    expect(sent.filter((call) => call.method === 'PUT')).toHaveLength(1)
  })

  it('sends nothing more after the user stopped it', async () => {
    const stop = new AbortController()
    const sent = server([], () => null)
    const upload = uploadFile('p', file(), {
      signal: stop.signal,
      onProgress: () => stop.abort(),
    })

    await expect(upload).rejects.toThrow()
    expect(sent.filter((call) => call.method === 'PUT')).toHaveLength(1)
  })
})
