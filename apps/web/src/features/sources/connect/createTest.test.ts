import { createRoot, flush } from 'solid-js'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { createTest, TEST_TIME_LIMIT_MS } from './createTest'

describe('createTest', () => {
  afterEach(() => {
    vi.useRealTimers()
  })

  it('stops a test that gets no answer after the time limit', async () => {
    vi.useFakeTimers()
    let signal: AbortSignal | undefined
    globalThis.fetch = vi.fn((input: RequestInfo | URL, init?: RequestInit) => {
      signal = (input instanceof Request ? input : new Request(input, init)).signal
      return new Promise<Response>((_, reject) => {
        signal?.addEventListener('abort', () => reject(signal?.reason))
      })
    }) as typeof fetch

    const { test, dispose } = createRoot((dispose) => ({
      test: createTest('01950000-0000-7000-8000-0000000000b1'),
      dispose,
    }))
    const run = test.run({ kind: 'postgres', config: {} })
    flush()
    await vi.advanceTimersByTimeAsync(TEST_TIME_LIMIT_MS - 1)
    flush()
    expect(test.state().status).toBe('running')
    await vi.advanceTimersByTimeAsync(1)
    await run
    flush()
    expect(test.state().status).toBe('timeout')
    expect(signal?.aborted).toBe(true)
    dispose()
  })
})
