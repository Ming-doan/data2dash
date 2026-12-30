import { createRoot, flush } from 'solid-js'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  computeReconnectDelay,
  createLiveSocket,
  parseServerMessage,
  type WebSocketLike,
} from './ws'

class MockWebSocket implements WebSocketLike {
  readonly url: string
  readyState = 0
  onopen: ((event: Event) => void) | null = null
  onclose: ((event: CloseEvent) => void) | null = null
  onerror: ((event: Event) => void) | null = null
  onmessage: ((event: MessageEvent<unknown>) => void) | null = null
  sent: string[] = []
  closedWith: { code: number | undefined; reason: string | undefined } | null = null
  private readonly closeTriggersOnClose: boolean

  constructor(url: string, closeTriggersOnClose = true) {
    this.url = url
    this.closeTriggersOnClose = closeTriggersOnClose
  }

  send(data: string): void {
    this.sent.push(data)
  }

  close(code?: number, reason?: string): void {
    this.closedWith = { code, reason }
    this.readyState = 3
    if (this.closeTriggersOnClose) {
      this.onclose?.({ code: code ?? 1000, reason: reason ?? '' } as CloseEvent)
    }
  }

  emitOpen(): void {
    this.readyState = 1
    this.onopen?.(new Event('open'))
  }

  emitMessage(data: unknown): void {
    this.onmessage?.({ data } as MessageEvent<unknown>)
  }

  emitServerClose(code = 1001, reason = 'server stops'): void {
    this.readyState = 3
    this.onclose?.({ code, reason } as CloseEvent)
  }
}

describe('websocket client', () => {
  beforeEach(() => {
    vi.useFakeTimers()
  })

  afterEach(() => {
    vi.useRealTimers()
  })

  it('computes exponential backoff with jitter capped at maxDelayMs', () => {
    const policy = {
      baseDelayMs: 500,
      maxDelayMs: 4000,
      jitterRatio: 0.5,
      random: () => 0,
    }
    expect(computeReconnectDelay(0, policy)).toBe(250)
    expect(computeReconnectDelay(1, policy)).toBe(500)
    expect(computeReconnectDelay(2, policy)).toBe(1000)
    expect(computeReconnectDelay(4, policy)).toBe(2000)

    const maxPolicy = { ...policy, random: () => 1 }
    expect(computeReconnectDelay(0, maxPolicy)).toBe(500)
    expect(computeReconnectDelay(3, maxPolicy)).toBe(4000)
    expect(computeReconnectDelay(6, maxPolicy)).toBe(4000)
  })

  it('parses the events of runners', () => {
    const event = { type: 'runner_status', runner_id: 'r1', status: 'online' }
    expect(parseServerMessage(JSON.stringify(event))).toEqual(event)
    expect(parseServerMessage(JSON.stringify({ ...event, status: 'asleep' }))).toBeNull()
    expect(parseServerMessage(JSON.stringify({ ...event, runner_id: 1 }))).toBeNull()
  })

  it('parses typed server messages and ignores malformed ones', () => {
    expect(parseServerMessage('{"type":"heartbeat"}')).toEqual({ type: 'heartbeat' })
    expect(
      parseServerMessage(
        '{"type":"source_discovery","project_id":"p1","source_id":"s1","status":"running","tables_discovered":42}',
      ),
    ).toEqual({
      type: 'source_discovery',
      project_id: 'p1',
      source_id: 's1',
      status: 'running',
      tables_discovered: 42,
    })
    expect(
      parseServerMessage(
        '{"type":"source_discovery","project_id":"p1","source_id":"s1","status":"failed","tables_discovered":0,"error_code":"runner_offline"}',
      ),
    ).toEqual({
      type: 'source_discovery',
      project_id: 'p1',
      source_id: 's1',
      status: 'failed',
      tables_discovered: 0,
      error_code: 'runner_offline',
    })
    expect(parseServerMessage('{"type":"unknown"}')).toBeNull()
    expect(parseServerMessage('not-json')).toBeNull()
    expect(parseServerMessage(123)).toBeNull()
    expect(
      parseServerMessage(
        JSON.stringify({
          type: 'chat_turn_event',
          project_id: 'p1',
          chat_id: 'c1',
          turn_id: 't1',
          seq: 3,
          event: { type: 'text', block: 0, text: 'Hello' },
        }),
      ),
    ).toEqual({
      type: 'chat_turn_event',
      project_id: 'p1',
      chat_id: 'c1',
      turn_id: 't1',
      seq: 3,
      event: { type: 'text', block: 0, text: 'Hello' },
    })
    expect(
      parseServerMessage(
        JSON.stringify({
          type: 'chat_turn_event',
          project_id: 'p1',
          chat_id: 'c1',
          turn_id: 't1',
          seq: 'bad',
          event: { type: 'running' },
        }),
      ),
    ).toBeNull()
  })

  it('reconnects with backoff after server close and resets attempt on open', () => {
    const sockets: MockWebSocket[] = []
    let disposeRoot: (() => void) | undefined

    const live = createRoot((dispose) => {
      disposeRoot = dispose
      return createLiveSocket({
        url: 'ws://example.com/ws/app',
        heartbeatTimeoutMs: 0,
        connectTimeoutMs: 0,
        reconnect: { baseDelayMs: 100, maxDelayMs: 1000, jitterRatio: 0, random: () => 0 },
        createWebSocket: (url) => {
          const ws = new MockWebSocket(url)
          sockets.push(ws)
          return ws
        },
      })
    })

    try {
      expect(live.state()).toBe('disconnected')
      live.connect()
      flush()
      expect(live.state()).toBe('connecting')
      expect(sockets).toHaveLength(1)

      sockets[0]?.emitOpen()
      flush()
      expect(live.state()).toBe('connected')
      expect(live.attempt()).toBe(0)

      sockets[0]?.emitServerClose()
      flush()
      expect(live.state()).toBe('reconnecting')
      expect(live.attempt()).toBe(1)

      vi.advanceTimersByTime(99)
      expect(sockets).toHaveLength(1)
      vi.advanceTimersByTime(1)
      expect(sockets).toHaveLength(2)

      sockets[1]?.emitServerClose()
      flush()
      expect(live.attempt()).toBe(2)
      vi.advanceTimersByTime(199)
      expect(sockets).toHaveLength(2)
      vi.advanceTimersByTime(1)
      expect(sockets).toHaveLength(3)

      sockets[2]?.emitOpen()
      flush()
      expect(live.state()).toBe('connected')
      expect(live.attempt()).toBe(0)
    } finally {
      live.dispose()
      disposeRoot?.()
    }
  })

  it('replaces silent socket immediately on heartbeat timeout without waiting for onclose and ignores late events', () => {
    const sockets: MockWebSocket[] = []
    const received: string[] = []
    let disposeRoot: (() => void) | undefined

    const live = createRoot((dispose) => {
      disposeRoot = dispose
      return createLiveSocket({
        url: 'ws://example.com/ws/app',
        heartbeatTimeoutMs: 1000,
        connectTimeoutMs: 0,
        reconnect: { baseDelayMs: 200, maxDelayMs: 1000, jitterRatio: 0, random: () => 0 },
        createWebSocket: (url) => {
          // close() does not fire onclose synchronously, simulating a silent TCP drop.
          const ws = new MockWebSocket(url, false)
          sockets.push(ws)
          return ws
        },
      })
    })

    try {
      const unsubscribe = live.subscribe((msg) => {
        received.push(msg.type)
      })

      live.connect()
      sockets[0]?.emitOpen()
      flush()

      vi.advanceTimersByTime(800)
      sockets[0]?.emitMessage('{"type":"heartbeat"}')
      flush()
      expect(received).toEqual(['heartbeat'])
      expect(live.lastHeartbeatAt()).not.toBeNull()
      expect(live.state()).toBe('connected')

      // Timer was reset by heartbeat, so 800ms later it is still connected.
      vi.advanceTimersByTime(800)
      flush()
      expect(live.state()).toBe('connected')

      // Crossing 1000ms without a heartbeat replaces the socket at once without waiting for onclose.
      vi.advanceTimersByTime(200)
      flush()
      const staleSocket = sockets[0]
      expect(staleSocket?.closedWith?.code).toBe(4000)
      expect(staleSocket?.onclose).toBeNull()
      expect(live.state()).toBe('reconnecting')

      vi.advanceTimersByTime(200)
      flush()
      expect(sockets).toHaveLength(2)

      sockets[1]?.emitOpen()
      flush()
      expect(live.state()).toBe('connected')

      // Late events on the abandoned socket cannot disturb the new connection.
      staleSocket?.emitMessage('{"type":"heartbeat"}')
      staleSocket?.emitServerClose()
      flush()
      expect(live.state()).toBe('connected')
      expect(received).toEqual(['heartbeat'])

      unsubscribe()
    } finally {
      live.dispose()
      disposeRoot?.()
    }
  })

  it('replaces a socket stuck in CONNECTING after connectTimeoutMs', () => {
    const sockets: MockWebSocket[] = []
    let disposeRoot: (() => void) | undefined

    const live = createRoot((dispose) => {
      disposeRoot = dispose
      return createLiveSocket({
        url: 'ws://example.com/ws/app',
        heartbeatTimeoutMs: 0,
        connectTimeoutMs: 500,
        reconnect: { baseDelayMs: 100, maxDelayMs: 1000, jitterRatio: 0, random: () => 0 },
        createWebSocket: (url) => {
          const ws = new MockWebSocket(url, false)
          sockets.push(ws)
          return ws
        },
      })
    })

    try {
      live.connect()
      flush()
      expect(live.state()).toBe('connecting')
      expect(sockets).toHaveLength(1)

      vi.advanceTimersByTime(500)
      flush()
      expect(sockets[0]?.closedWith?.reason).toBe('connect_timeout')
      expect(live.state()).toBe('reconnecting')

      vi.advanceTimersByTime(100)
      flush()
      expect(sockets).toHaveLength(2)
      sockets[1]?.emitOpen()
      flush()
      expect(live.state()).toBe('connected')
    } finally {
      live.dispose()
      disposeRoot?.()
    }
  })

  it('allows connect() again after disconnect()', () => {
    const sockets: MockWebSocket[] = []
    let disposeRoot: (() => void) | undefined

    const live = createRoot((dispose) => {
      disposeRoot = dispose
      return createLiveSocket({
        url: 'ws://example.com/ws/app',
        heartbeatTimeoutMs: 0,
        connectTimeoutMs: 0,
        createWebSocket: (url) => {
          const ws = new MockWebSocket(url)
          sockets.push(ws)
          return ws
        },
      })
    })

    try {
      live.connect()
      sockets[0]?.emitOpen()
      flush()
      expect(live.state()).toBe('connected')
      expect(sockets).toHaveLength(1)

      live.disconnect()
      flush()
      expect(live.state()).toBe('disconnected')

      live.connect()
      flush()
      expect(sockets).toHaveLength(2)
      expect(live.state()).toBe('connecting')

      sockets[1]?.emitOpen()
      flush()
      expect(live.state()).toBe('connected')
    } finally {
      live.dispose()
      disposeRoot?.()
    }
  })
})
