import { type Accessor, createSignal } from 'solid-js'
import type { components } from './schema.d'

export type ChatTurnStreamEvent = components['schemas']['ChatTurnStreamEvent']

export type ServerWsMessage =
  | {
      type: 'heartbeat'
    }
  | {
      type: 'source_discovery'
      project_id: string
      source_id: string
      status: 'running' | 'succeeded' | 'failed'
      tables_discovered: number
      error_code?: string
    }
  | {
      type: 'project_access_changed'
      project_id: string
      role: 'owner' | 'editor' | 'viewer' | null
    }
  | {
      type: 'project_members_changed'
      project_id: string
    }
  | {
      type: 'runner_status'
      runner_id: string
      status: 'online' | 'offline' | 'update_needed' | 'revoked'
    }
  | {
      type: 'chat_turn_event'
      project_id: string
      chat_id: string
      turn_id: string
      seq: number
      event: ChatTurnStreamEvent
    }

export type ClientWsMessage = {
  type: 'ping'
}

export type WsConnectionState = 'connecting' | 'connected' | 'reconnecting' | 'disconnected'

export interface ReconnectPolicy {
  baseDelayMs: number
  maxDelayMs: number
  jitterRatio: number
  random: () => number
}

export interface WebSocketLike {
  readonly readyState: number
  onopen: ((event: Event) => void) | null
  onclose: ((event: CloseEvent) => void) | null
  onerror: ((event: Event) => void) | null
  onmessage: ((event: MessageEvent<unknown>) => void) | null
  send: (data: string) => void
  close: (code?: number, reason?: string) => void
}

export interface LiveSocketOptions {
  url?: string
  reconnect?: Partial<ReconnectPolicy>
  heartbeatTimeoutMs?: number
  connectTimeoutMs?: number
  createWebSocket?: (url: string) => WebSocketLike
}

export interface LiveSocket {
  state: Accessor<WsConnectionState>
  attempt: Accessor<number>
  lastHeartbeatAt: Accessor<number | null>
  connect: () => void
  disconnect: () => void
  dispose: () => void
  send: (message: ClientWsMessage) => boolean
  subscribe: (handler: (message: ServerWsMessage) => void) => () => void
}

const WS_CONNECTING = 0
const WS_OPEN = 1
const TIMEOUT_CLOSE_CODE = 4000

const DEFAULT_RECONNECT_POLICY: ReconnectPolicy = {
  baseDelayMs: 500,
  maxDelayMs: 30_000,
  jitterRatio: 0.5,
  random: Math.random,
}

// Server sends {"type":"heartbeat"} every 25s; missing 35s indicates a stalled connection.
const DEFAULT_HEARTBEAT_TIMEOUT_MS = 35_000
const DEFAULT_CONNECT_TIMEOUT_MS = 10_000

export function defaultAppWsUrl(): string {
  if (typeof window === 'undefined') return 'ws://localhost/ws/app'
  const protocol = window.location.protocol === 'https:' ? 'wss:' : 'ws:'
  return `${protocol}//${window.location.host}/ws/app`
}

export function computeReconnectDelay(attempt: number, policy: ReconnectPolicy): number {
  const safeAttempt = Math.max(0, attempt)
  const exponential = Math.min(policy.maxDelayMs, policy.baseDelayMs * 2 ** safeAttempt)
  const minDelay = exponential * (1 - policy.jitterRatio)
  const sample = Math.min(1, Math.max(0, policy.random()))
  return Math.round(minDelay + sample * (exponential - minDelay))
}

export function parseServerMessage(raw: unknown): ServerWsMessage | null {
  if (typeof raw !== 'string') return null
  try {
    const parsed: unknown = JSON.parse(raw)
    if (typeof parsed !== 'object' || parsed === null) return null
    const candidate = parsed as Record<string, unknown>
    if (candidate.type === 'heartbeat') {
      return { type: 'heartbeat' }
    }
    if (
      candidate.type === 'source_discovery' &&
      typeof candidate.project_id === 'string' &&
      typeof candidate.source_id === 'string' &&
      (candidate.status === 'running' ||
        candidate.status === 'succeeded' ||
        candidate.status === 'failed') &&
      typeof candidate.tables_discovered === 'number' &&
      Number.isFinite(candidate.tables_discovered)
    ) {
      const msg: Extract<ServerWsMessage, { type: 'source_discovery' }> = {
        type: 'source_discovery',
        project_id: candidate.project_id,
        source_id: candidate.source_id,
        status: candidate.status,
        tables_discovered: candidate.tables_discovered,
      }
      if (typeof candidate.error_code === 'string') {
        msg.error_code = candidate.error_code
      }
      return msg
    }
    if (
      candidate.type === 'project_access_changed' &&
      typeof candidate.project_id === 'string' &&
      (candidate.role === null ||
        candidate.role === 'owner' ||
        candidate.role === 'editor' ||
        candidate.role === 'viewer')
    ) {
      return {
        type: 'project_access_changed',
        project_id: candidate.project_id,
        role: candidate.role,
      }
    }
    if (
      candidate.type === 'runner_status' &&
      typeof candidate.runner_id === 'string' &&
      (candidate.status === 'online' ||
        candidate.status === 'offline' ||
        candidate.status === 'update_needed' ||
        candidate.status === 'revoked')
    ) {
      return {
        type: 'runner_status',
        runner_id: candidate.runner_id,
        status: candidate.status,
      }
    }
    if (candidate.type === 'project_members_changed' && typeof candidate.project_id === 'string') {
      return {
        type: 'project_members_changed',
        project_id: candidate.project_id,
      }
    }
    if (
      candidate.type === 'chat_turn_event' &&
      typeof candidate.project_id === 'string' &&
      typeof candidate.chat_id === 'string' &&
      typeof candidate.turn_id === 'string' &&
      typeof candidate.seq === 'number' &&
      Number.isFinite(candidate.seq) &&
      typeof candidate.event === 'object' &&
      candidate.event !== null &&
      typeof (candidate.event as Record<string, unknown>).type === 'string'
    ) {
      return {
        type: 'chat_turn_event',
        project_id: candidate.project_id,
        chat_id: candidate.chat_id,
        turn_id: candidate.turn_id,
        seq: candidate.seq,
        event: candidate.event as ChatTurnStreamEvent,
      }
    }
    return null
  } catch {
    return null
  }
}

export function createLiveSocket(options: LiveSocketOptions = {}): LiveSocket {
  const policy: ReconnectPolicy = {
    ...DEFAULT_RECONNECT_POLICY,
    ...options.reconnect,
  }
  const heartbeatTimeoutMs = options.heartbeatTimeoutMs ?? DEFAULT_HEARTBEAT_TIMEOUT_MS
  const connectTimeoutMs = options.connectTimeoutMs ?? DEFAULT_CONNECT_TIMEOUT_MS
  const createSocket =
    options.createWebSocket ?? ((url: string) => new WebSocket(url) as unknown as WebSocketLike)

  const [state, setState] = createSignal<WsConnectionState>('disconnected')
  const [attempt, setAttempt] = createSignal(0)
  const [lastHeartbeatAt, setLastHeartbeatAt] = createSignal<number | null>(null)

  const subscribers = new Set<(message: ServerWsMessage) => void>()

  let socket: WebSocketLike | null = null
  let reconnectTimer: ReturnType<typeof setTimeout> | null = null
  let heartbeatTimer: ReturnType<typeof setTimeout> | null = null
  let connectTimer: ReturnType<typeof setTimeout> | null = null
  let reconnectAttempt = 0
  let currentState: WsConnectionState = 'disconnected'
  let shouldReconnect = false
  let disposed = false

  const updateState = (nextState: WsConnectionState) => {
    currentState = nextState
    setState(nextState)
  }

  const updateAttempt = (nextAttempt: number) => {
    reconnectAttempt = nextAttempt
    setAttempt(nextAttempt)
  }

  const clearReconnectTimer = () => {
    if (reconnectTimer !== null) {
      clearTimeout(reconnectTimer)
      reconnectTimer = null
    }
  }

  const clearHeartbeatTimer = () => {
    if (heartbeatTimer !== null) {
      clearTimeout(heartbeatTimer)
      heartbeatTimer = null
    }
  }

  const clearConnectTimer = () => {
    if (connectTimer !== null) {
      clearTimeout(connectTimer)
      connectTimer = null
    }
  }

  const detachSocket = (target: WebSocketLike) => {
    target.onopen = null
    target.onclose = null
    target.onerror = null
    target.onmessage = null
  }

  const abandonSocket = (target: WebSocketLike, reason: string) => {
    if (socket !== target) return
    socket = null
    detachSocket(target)
    clearConnectTimer()
    clearHeartbeatTimer()
    try {
      target.close(TIMEOUT_CLOSE_CODE, reason)
    } catch {
      // Ignore close errors on an already broken socket.
    }
    if (shouldReconnect && !disposed) {
      scheduleReconnect()
    } else {
      updateState('disconnected')
    }
  }

  const armHeartbeatTimer = (target: WebSocketLike) => {
    clearHeartbeatTimer()
    if (heartbeatTimeoutMs <= 0) return
    heartbeatTimer = setTimeout(() => {
      if (socket === target && target.readyState === WS_OPEN) {
        abandonSocket(target, 'heartbeat_timeout')
      }
    }, heartbeatTimeoutMs)
  }

  const armConnectTimer = (target: WebSocketLike) => {
    clearConnectTimer()
    if (connectTimeoutMs <= 0) return
    connectTimer = setTimeout(() => {
      if (socket === target && target.readyState === WS_CONNECTING) {
        abandonSocket(target, 'connect_timeout')
      }
    }, connectTimeoutMs)
  }

  const scheduleReconnect = () => {
    if (!shouldReconnect || disposed || reconnectTimer !== null) return
    const delayMs = computeReconnectDelay(reconnectAttempt, policy)
    updateAttempt(reconnectAttempt + 1)
    updateState('reconnecting')
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null
      openSocket(true)
    }, delayMs)
  }

  const openSocket = (isRetry: boolean) => {
    if (disposed || !shouldReconnect) return
    if (socket && (socket.readyState === WS_CONNECTING || socket.readyState === WS_OPEN)) {
      return
    }
    clearReconnectTimer()
    updateState(isRetry ? 'reconnecting' : 'connecting')

    const url = options.url ?? defaultAppWsUrl()
    const next = createSocket(url)
    socket = next
    armConnectTimer(next)

    next.onopen = () => {
      if (socket !== next) return
      clearConnectTimer()
      updateAttempt(0)
      updateState('connected')
      armHeartbeatTimer(next)
    }

    next.onmessage = (event) => {
      if (socket !== next) return
      armHeartbeatTimer(next)
      const message = parseServerMessage(event.data)
      if (!message) return
      if (message.type === 'heartbeat') {
        setLastHeartbeatAt(Date.now())
      }
      for (const handler of subscribers) {
        handler(message)
      }
    }

    next.onerror = () => {
      // Browser fires close after error; reconnect is handled in onclose.
    }

    next.onclose = () => {
      if (socket !== next) return
      detachSocket(next)
      socket = null
      clearConnectTimer()
      clearHeartbeatTimer()
      if (shouldReconnect && !disposed) {
        scheduleReconnect()
      } else {
        updateState('disconnected')
      }
    }
  }

  const onOnline = () => {
    if (!shouldReconnect || disposed || currentState !== 'reconnecting') return
    clearReconnectTimer()
    updateAttempt(0)
    openSocket(true)
  }

  if (typeof window !== 'undefined') {
    window.addEventListener('online', onOnline)
  }

  const connect = () => {
    if (disposed) return
    if (currentState === 'disconnected') {
      updateAttempt(0)
    }
    shouldReconnect = true
    openSocket(reconnectAttempt > 0)
  }

  const teardown = (permanent: boolean) => {
    shouldReconnect = false
    if (permanent) {
      disposed = true
      if (typeof window !== 'undefined') {
        window.removeEventListener('online', onOnline)
      }
    }
    clearReconnectTimer()
    clearConnectTimer()
    clearHeartbeatTimer()
    if (socket) {
      const active = socket
      socket = null
      detachSocket(active)
      try {
        active.close(1000, 'client_disconnect')
      } catch {
        // Ignore close errors during teardown.
      }
    }
  }

  const disconnect = () => {
    if (disposed) return
    teardown(false)
    updateAttempt(0)
    updateState('disconnected')
  }

  const dispose = () => {
    teardown(true)
  }

  const send = (message: ClientWsMessage): boolean => {
    if (!socket || socket.readyState !== WS_OPEN) return false
    socket.send(JSON.stringify(message))
    return true
  }

  const subscribe = (handler: (message: ServerWsMessage) => void) => {
    subscribers.add(handler)
    return () => {
      subscribers.delete(handler)
    }
  }

  return {
    state,
    attempt,
    lastHeartbeatAt,
    connect,
    disconnect,
    dispose,
    send,
    subscribe,
  }
}
