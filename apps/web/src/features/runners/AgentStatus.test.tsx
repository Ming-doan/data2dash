import { memoryHistory } from '@solidjs/router'
import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { WebSocketLike } from '../../api/ws'
import { App } from '../../app/App'
import type { RunnerAgent } from './agentApi'
import type { Runner } from './api'

const ID = '01950000-0000-7000-8000-0000000000a1'
const RUNNER: Runner = {
  id: ID,
  name: 'Laptop',
  status: 'online',
  connected_twice: false,
  created_at: '2026-12-28T20:00:00Z',
  pairing_expires_at: null,
  paired_at: '2026-12-28T20:01:00Z',
  last_seen_at: '2026-12-28T20:02:00Z',
  software: '0.4.0',
  keys: null,
  projects: [],
}

function agent(changes: Partial<RunnerAgent> = {}): RunnerAgent {
  return {
    agent: 'claude',
    state: 'ready',
    version: '2.1.355',
    minimum_version: '2.1.355',
    login_method: 'claude-plan',
    login_ends_at: '2027-02-20T12:00:00Z',
    ends_soon: false,
    ...changes,
  }
}

const ENDING = { login_ends_at: '2027-01-05T12:00:00Z', ends_soon: true }

const server = {
  runners: [] as Runner[],
  agent: agent(),
  /** The code of the error that the status request answers with. */
  failure: undefined as string | undefined,
  /** How many status requests the rate limit refuses first. */
  limited: 0,
  retryAfter: 1,
  /** Holds back the status answers until it is called. */
  release: undefined as Promise<void> | undefined,
  inFlight: 0,
  mostAtOnce: 0,
  listFails: false,
  asked: 0,
  language: 'en',
}

function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  })
}

const failed = (code: string) => json({ code, message_key: `errors.${code}` }, 503)

async function status(): Promise<Response> {
  server.asked++
  if (server.limited > 0) {
    server.limited--
    const body = { code: 'rate_limited', message_key: 'errors.rate_limited' }
    return json({ ...body, details: { retry_after_seconds: server.retryAfter } }, 429)
  }
  server.mostAtOnce = Math.max(server.mostAtOnce, ++server.inFlight)
  await new Promise((resolve) => setTimeout(resolve, 5))
  const answered = server.failure ? failed(server.failure) : json(server.agent)
  await server.release
  server.inFlight--
  return answered
}

async function answer(request: Request): Promise<Response> {
  const { pathname } = new URL(request.url)
  if (pathname.endsWith('/agent')) return status()
  switch (pathname) {
    case '/api/v1/auth/me':
      return json({
        id: '01950000-0000-7000-8000-000000000001',
        email: 'ada@example.com',
        display_name: null,
        language: server.language,
        theme: 'system',
      })
    case '/api/v1/runners':
      return server.listFails ? failed('internal_error') : json(server.runners)
    default:
      return json([])
  }
}

class Socket implements WebSocketLike {
  static current: Socket | undefined
  readyState = 0
  onopen: ((event: Event) => void) | null = null
  onclose: ((event: CloseEvent) => void) | null = null
  onerror: ((event: Event) => void) | null = null
  onmessage: ((event: MessageEvent<unknown>) => void) | null = null
  constructor() {
    Socket.current = this
  }
  send() {}
  close() {}
  open() {
    this.readyState = 1
    this.onopen?.(new Event('open'))
  }
  runnerStatus(status: string) {
    const data = JSON.stringify({ type: 'runner_status', runner_id: ID, status })
    this.onmessage?.({ data } as MessageEvent<unknown>)
  }
}

let dispose: (() => void) | undefined

function open(path: string) {
  const container = document.createElement('div')
  document.body.appendChild(container)
  dispose = render(
    () => (
      <App
        history={memoryHistory(path)}
        liveSocketOptions={{ createWebSocket: () => new Socket() }}
      />
    ),
    container,
  )
}

const find = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`)
const text = (id: string) => find(id)?.textContent ?? ''

async function until<T>(read: () => T | null | undefined | false): Promise<T> {
  return vi.waitFor(
    () => {
      flush()
      const value = read()
      expect(value).toBeTruthy()
      return value as T
    },
    { timeout: 4000 },
  )
}

beforeEach(() => {
  window.localStorage.clear()
  document.documentElement.lang = 'en'
  Object.assign(server, {
    runners: [RUNNER],
    agent: agent(),
    failure: undefined,
    limited: 0,
    retryAfter: 1,
    release: undefined,
    inFlight: 0,
    mostAtOnce: 0,
    listFails: false,
    asked: 0,
    language: 'en',
  })
  Socket.current = undefined
  globalThis.fetch = vi.fn((input: RequestInfo | URL, init?: RequestInit) =>
    answer(input instanceof Request ? input : new Request(input, init)),
  ) as typeof fetch
})

afterEach(() => {
  vi.useRealTimers()
  dispose?.()
  document.body.innerHTML = ''
  vi.restoreAllMocks()
})

describe('AI program of a runner', () => {
  const card = async () => {
    open('/settings?tab=runner')
    return until(() => find('agent-state'))
  }

  it('shows the program, the version, the sign-in and when it ends', async () => {
    await card()

    expect(text('agent-program')).toBe('Claude Code')
    expect(text('agent-version')).toBe('2.1.355')
    expect(text('agent-method')).toBe('Claude plan')
    expect(text('agent-ends-at')).toBe('February 20, 2027')
    expect(text('agent-state')).toBe('Ready to use.')
  })

  it('says that an API key has no end date', async () => {
    server.agent = agent({ login_method: 'anthropic-api-key', login_ends_at: null })
    await card()

    expect(text('agent-method')).toBe('Anthropic API key')
    expect(text('agent-ends-at')).toBe('No end date')
  })

  it.each([
    ['not_set_up', 'No AI program is set up yet', 'data2dash login'],
    ['not_installed', 'is not installed', 'data2dash login'],
    ['outdated', 'Version 2.1.355 or newer is needed', 'data2dash update'],
    ['not_logged_in', 'is not signed in', 'data2dash login'],
    ['other_login', 'signed in another way', 'data2dash login'],
    ['not_supported', 'cannot be used yet', 'data2dash login'],
    ['unknown', 'could not check', 'data2dash logs'],
  ] as const)('says what to do for %s', async (state, sentence, command) => {
    server.agent = agent({ state, login_ends_at: null })
    await card()

    expect(text('agent-state')).toContain(sentence)
    expect(text('agent-state')).toContain(command)
  })

  it('shows a failed request as an error and asks again', async () => {
    server.failure = 'runner_timeout'
    open('/settings?tab=runner')
    const retry = await until(() => find('agent-retry'))
    expect(text('agent-card')).toContain('The runner took too long to answer.')
    expect(find('agent-state')).toBeNull()

    server.failure = undefined
    retry.click()

    await until(() => find('agent-state'))
  })

  it('asks no runner that is not connected', async () => {
    server.runners = [{ ...RUNNER, status: 'offline' }]
    open('/settings?tab=runner')
    await until(() => find('runner-row'))

    expect(find('agent-card')).toBeNull()
    expect(server.asked).toBe(0)
  })
})

describe('Sign-in that ends soon', () => {
  it('warns the owner on any page, with the date and the command', async () => {
    server.agent = agent(ENDING)
    open('/app')

    const banner = await until(() => find('login-ends-banner'))

    expect(banner.textContent).toContain('Laptop')
    expect(banner.textContent).toContain('Your Claude sign-in ends around January 5, 2027.')
    expect(banner.textContent).toContain('data2dash login')
  })

  it('writes it in Vietnamese', async () => {
    server.language = 'vi'
    server.agent = agent(ENDING)
    open('/app')

    const banner = await until(
      () =>
        find('login-ends-banner')?.textContent?.includes('Claude của bạn') &&
        find('login-ends-banner'),
    )

    expect(banner.textContent).toContain('5 tháng 1, 2027')
  })

  it('stays away when the end is far', async () => {
    open('/app')
    await until(() => server.asked === 1)
    await new Promise((resolve) => setTimeout(resolve, 50))
    flush()

    expect(find('login-ends-banner')).toBeNull()
    expect(find('login-ends-error')).toBeNull()
  })

  it('asks once, and again when the runner connects', async () => {
    open('/app')
    await until(() => Socket.current)
    Socket.current?.open()
    await until(() => server.asked === 1)

    server.agent = agent(ENDING)
    Socket.current?.runnerStatus('online')

    await until(() => find('login-ends-banner'))
    expect(server.asked).toBe(2)
  })

  it('shows a failed check as an error with a retry', async () => {
    server.failure = 'runner_timeout'
    open('/app')
    const retry = await until(() => find('login-ends-retry'))
    expect(text('login-ends-error')).toContain('Could not check your AI sign-in.')

    server.failure = undefined
    server.agent = agent(ENDING)
    retry.click()

    await until(() => find('login-ends-banner'))
    expect(find('login-ends-error')).toBeNull()
  })

  it('shows a failed read of the runners as an error with a retry', async () => {
    server.listFails = true
    server.agent = agent(ENDING)
    open('/app')
    const retry = await until(() => find('login-ends-retry'))

    server.listFails = false
    retry.click()

    await until(() => find('login-ends-banner'))
  })

  it.each(['runner_offline', 'runner_outdated'])('shows no error for %s', async (code) => {
    server.failure = code
    open('/app')
    await until(() => server.asked === 1)
    await new Promise((resolve) => setTimeout(resolve, 50))
    flush()

    expect(find('login-ends-error')).toBeNull()
  })

  it('drops an old error when the retry finds the runner offline', async () => {
    server.failure = 'runner_timeout'
    open('/app')
    const retry = await until(() => find('login-ends-retry'))

    server.failure = 'runner_offline'
    retry.click()
    await until(() => server.asked === 2)

    await until(() => !find('login-ends-error'))
  })

  it('asks once for each runner, a few at a time, for the banner and the cards', async () => {
    server.runners = Array.from({ length: 12 }, (_, i) => ({ ...RUNNER, id: `${ID}-${i}` }))
    server.agent = agent(ENDING)
    open('/settings?tab=runner')

    await until(() => document.querySelectorAll('[data-testid="agent-state"]').length === 12)

    expect(document.querySelectorAll('[data-testid="login-ends-banner"]')).toHaveLength(12)
    expect(server.asked).toBe(12)
    expect(server.mostAtOnce).toBeLessThanOrEqual(3)
  })

  /** Lets this much time pass on the fake clock. */
  async function pass(ms: number) {
    for (let left = ms; left > 0; left -= 100) {
      await vi.advanceTimersByTimeAsync(100)
      flush()
    }
  }

  const fakeClock = () => vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'Date'] })

  it('waits and asks again when the rate limit refuses, without an error', async () => {
    fakeClock()
    server.limited = 1
    server.agent = agent(ENDING)
    open('/settings?tab=runner')
    await pass(1000)
    expect(find('login-ends-error')).toBeNull()
    expect(find('agent-retry')).toBeNull()
    expect(server.asked).toBe(1)

    await pass(3000)

    expect(find('login-ends-banner')).not.toBeNull()
    expect(find('agent-state')).not.toBeNull()
    expect(server.asked).toBe(2)
  })

  it('waits as long as the server asks', async () => {
    fakeClock()
    server.limited = 1
    server.retryAfter = 10
    open('/app')

    await pass(9500)
    expect(server.asked).toBe(1)

    await pass(1000)
    expect(server.asked).toBe(2)
  })

  it('stops after three more tries and offers a retry', async () => {
    fakeClock()
    server.limited = Number.POSITIVE_INFINITY
    open('/settings?tab=runner')

    await pass(20_000)
    expect(server.asked).toBe(3)
    expect(find('login-ends-error')).toBeNull()

    await pass(60_000)
    expect(server.asked).toBe(4)
    expect(text('login-ends-error')).toContain('Too many')
    expect(find('agent-retry')).not.toBeNull()

    server.limited = 0
    find('agent-retry')?.click()
    await pass(500)
    expect(find('agent-state')).not.toBeNull()
    expect(find('login-ends-error')).toBeNull()
  })

  const offline = () => {
    server.runners = [{ ...RUNNER, status: 'offline' }]
    Socket.current?.runnerStatus('offline')
  }

  async function connectedWithBanner() {
    server.agent = agent(ENDING)
    open('/settings?tab=runner')
    await until(() => Socket.current)
    Socket.current?.open()
    await until(() => find('login-ends-banner') && find('agent-state'))
  }

  it('drops the banner and the card of a runner that goes offline', async () => {
    await connectedWithBanner()

    offline()
    await until(() => !find('login-ends-banner'))
    expect(find('agent-card')).toBeNull()

    // It comes back with a new sign-in. Nothing of the old answer is shown.
    let release = () => {}
    server.release = new Promise((resolve) => {
      release = resolve
    })
    server.agent = agent()
    server.runners = [RUNNER]
    Socket.current?.runnerStatus('online')
    await until(() => find('agent-card'))
    expect(find('agent-state')).toBeNull()
    expect(find('login-ends-banner')).toBeNull()

    release()
    await until(() => find('agent-state'))
    expect(find('login-ends-banner')).toBeNull()
  })

  it('ignores an answer that arrives after the runner went offline', async () => {
    let release = () => {}
    server.release = new Promise((resolve) => {
      release = resolve
    })
    server.agent = agent(ENDING)
    open('/app')
    await until(() => Socket.current)
    Socket.current?.open()
    await until(() => server.asked === 1)

    offline()
    release()
    await new Promise((resolve) => setTimeout(resolve, 50))
    flush()

    expect(find('login-ends-banner')).toBeNull()
  })

  it('asks again after the socket was away', async () => {
    await connectedWithBanner()
    const asked = server.asked

    server.agent = agent()
    Socket.current?.onclose?.({} as CloseEvent)
    await until(() => Socket.current?.readyState === 0)
    Socket.current?.open()

    await until(() => !find('login-ends-banner') && find('agent-state'))
    expect(server.asked).toBe(asked + 1)
  })
})
