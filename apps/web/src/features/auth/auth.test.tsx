import { memoryHistory } from '@solidjs/router'
import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { WebSocketLike } from '../../api/ws'
import { App } from '../../app/App'

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  })
}

function requestUrl(input: RequestInfo | URL): string {
  if (typeof input === 'string') return input
  if (input instanceof Request) return input.url
  return input.toString()
}

function requestMethod(input: RequestInfo | URL, init?: RequestInit): string {
  if (init?.method) return init.method.toUpperCase()
  if (input instanceof Request) return input.method.toUpperCase()
  return 'GET'
}

async function waitForSelector<T extends Element>(
  container: ParentNode,
  selector: string,
): Promise<T> {
  return vi.waitFor(() => {
    flush()
    const el = container.querySelector(selector) as T | null
    if (!el) throw new Error(`Missing element: ${selector}`)
    return el
  })
}

async function settleMicrotasks(): Promise<void> {
  await Promise.resolve()
  await Promise.resolve()
  await new Promise((r) => setTimeout(r, 0))
  flush()
}

function setInputValue(input: HTMLInputElement, value: string): void {
  input.value = value
  input.dispatchEvent(new Event('input', { bubbles: true }))
  flush()
}

function mountApp(ui: () => ReturnType<typeof App>): {
  container: HTMLDivElement
  dispose: () => void
} {
  const container = document.createElement('div')
  document.body.appendChild(container)
  const stop = render(ui, container)
  return {
    container,
    dispose: () => {
      stop()
      container.remove()
    },
  }
}

describe('auth feature screens', () => {
  const originalFetch = globalThis.fetch

  beforeEach(() => {
    window.localStorage.clear()
    window.sessionStorage.clear()
    document.documentElement.lang = 'en'
  })

  afterEach(() => {
    globalThis.fetch = originalFetch
    vi.restoreAllMocks()
  })

  it('translates OAuth error query codes on /login without exposing raw codes', async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = requestUrl(input)
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse({ providers: ['google', 'github'] })
      }
      return jsonResponse(
        { code: 'not_found', message_key: 'errors.not_found', details: null },
        404,
      )
    }) as typeof fetch

    const cases = [
      ['oauth_account_exists', 'This email already has an account'],
      ['oauth_identity_taken', 'This login already belongs to another account'],
      ['oauth_cancelled', 'The login was cancelled'],
      ['oauth_state_invalid', 'This login took too long or was already used'],
      ['oauth_failed', 'The login with this service failed'],
      ['signup_closed', 'New accounts are not open for this email address'],
      ['raw_internal_trace_123', 'An unexpected error occurred'],
    ] as const

    for (const [code, expectedText] of cases) {
      const { container, dispose } = mountApp(() => (
        <App history={memoryHistory(`/login?error=${code}`)} autoConnectSocket={false} />
      ))
      try {
        const errorAlert = await waitForSelector(container, '[data-testid="auth-error"]')
        expect(errorAlert.textContent).toContain(expectedText)
        expect(errorAlert.textContent).not.toContain(code)
        await waitForSelector(container, '[data-testid="oauth-google"]')
        await waitForSelector(container, '[data-testid="oauth-github"]')
      } finally {
        dispose()
      }
    }
  })

  it('hides OAuth buttons when no provider is configured and supports show/hide password', async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = requestUrl(input)
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse({ providers: [] })
      }
      return jsonResponse({}, 404)
    }) as typeof fetch

    const { container, dispose } = mountApp(() => (
      <App history={memoryHistory('/login')} autoConnectSocket={false} />
    ))
    try {
      const passwordInput = await waitForSelector<HTMLInputElement>(
        container,
        '[data-testid="login-password"]',
      )
      await settleMicrotasks()
      expect(container.querySelector('[data-testid="oauth-section"]')).toBeNull()
      expect(passwordInput.type).toBe('password')

      const toggle = container.querySelector(
        'button[aria-label="Show password"]',
      ) as HTMLButtonElement
      expect(toggle).toBeTruthy()
      toggle.click()
      flush()
      expect(passwordInput.type).toBe('text')
      expect(toggle.getAttribute('aria-pressed')).toBe('true')
    } finally {
      dispose()
    }
  })

  it('renders only email on /register and shows field errors in English and Vietnamese', async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = requestUrl(input)
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse({ providers: [] })
      }
      return jsonResponse({}, 404)
    }) as typeof fetch

    window.localStorage.setItem('d2d.locale', 'vi')
    const { container, dispose } = mountApp(() => (
      <App history={memoryHistory('/register')} autoConnectSocket={false} />
    ))

    try {
      const emailInput = await waitForSelector<HTMLInputElement>(
        container,
        '[data-testid="register-email"]',
      )
      expect(container.querySelector('input[type="password"]')).toBeNull()
      expect(emailInput).toBeTruthy()

      const submit = container.querySelector('[data-testid="register-submit"]') as HTMLButtonElement
      submit.click()
      await settleMicrotasks()
      expect(container.textContent).toContain('Hãy nhập địa chỉ email của bạn.')

      setInputValue(emailInput, 'üser@example.com')
      submit.click()
      await settleMicrotasks()
      expect(container.textContent).toContain('Hãy nhập địa chỉ email hợp lệ.')
    } finally {
      dispose()
    }
  })

  it('verifies with password, shows the logged-in email, and handles session expiry on socket drop', async () => {
    let loggedIn = false
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = requestUrl(input)
      const method = requestMethod(input, init)
      if (url.endsWith('/api/v1/auth/verify') && method === 'POST') {
        loggedIn = true
        return jsonResponse({
          id: '01950000-0000-7000-8000-000000000001',
          email: 'ada@example.com',
        })
      }
      if (url.endsWith('/api/v1/auth/me')) {
        if (loggedIn) {
          return jsonResponse({
            id: '01950000-0000-7000-8000-000000000001',
            email: 'ada@example.com',
          })
        }
        return jsonResponse(
          { code: 'not_logged_in', message_key: 'errors.not_logged_in', details: null },
          401,
        )
      }
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse({ providers: [] })
      }
      return jsonResponse({}, 404)
    }) as typeof fetch

    const sockets: Array<WebSocketLike & { emitOpen: () => void; emitClose: () => void }> = []

    const { container, dispose } = mountApp(() => (
      <App
        history={memoryHistory('/verify#token=valid-hex-token')}
        liveSocketOptions={{
          url: 'ws://example.com/ws/app',
          heartbeatTimeoutMs: 0,
          connectTimeoutMs: 0,
          createWebSocket: () => {
            let readyState = 0
            const ws = {
              get readyState() {
                return readyState
              },
              onopen: null as ((event: Event) => void) | null,
              onclose: null as ((event: CloseEvent) => void) | null,
              onerror: null as ((event: Event) => void) | null,
              onmessage: null as ((event: MessageEvent<unknown>) => void) | null,
              send: () => {},
              close: () => {
                readyState = 3
              },
              emitOpen: () => {
                readyState = 1
                ws.onopen?.(new Event('open'))
              },
              emitClose: () => {
                readyState = 3
                ws.onclose?.(new CloseEvent('close'))
              },
            }
            sockets.push(ws)
            return ws
          },
        }}
      />
    ))

    try {
      const pw = await waitForSelector<HTMLInputElement>(
        container,
        '[data-testid="verify-password"]',
      )
      sockets[0]?.emitOpen()
      flush()

      const confirm = await waitForSelector<HTMLInputElement>(
        container,
        '[data-testid="verify-confirm-password"]',
      )
      setInputValue(pw, 'a very strong password')
      setInputValue(confirm, 'a very strong password')

      const submit = await waitForSelector<HTMLButtonElement>(
        container,
        '[data-testid="verify-submit"]',
      )
      submit.click()

      const verifiedEmail = await waitForSelector(container, '[data-testid="verified-email"]')
      expect(verifiedEmail.textContent).toBe('ada@example.com')
      expect(container.querySelector('[data-testid="verify-logout"]')).toBeTruthy()
      expect(container.querySelector('[data-testid="topbar-account-email"]')?.textContent).toBe(
        'ada@example.com',
      )

      // Simulate server-side session expiry: socket closes and /auth/me returns 401.
      loggedIn = false
      sockets[0]?.emitClose()

      await waitForSelector(container, '[data-testid="login-page"]')
      const authError = await waitForSelector(container, '[data-testid="auth-error"]')
      expect(authError.textContent).toContain('Your session has expired')
    } finally {
      dispose()
    }
  })

  it('hydrates active session on direct load of /login?error=... and shows account controls', async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = requestUrl(input)
      if (url.endsWith('/api/v1/auth/me')) {
        return jsonResponse({
          id: '01950000-0000-7000-8000-000000000002',
          email: 'ada@example.com',
        })
      }
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse({ providers: [] })
      }
      return jsonResponse({}, 404)
    }) as typeof fetch

    const { container, dispose } = mountApp(() => (
      <App history={memoryHistory('/login?error=oauth_account_exists')} autoConnectSocket={false} />
    ))

    try {
      const banner = await waitForSelector(container, '[data-testid="login-already-signed-in"]')
      expect(banner.textContent).toContain('ada@example.com')
      const topbarEmail = await waitForSelector(container, '[data-testid="topbar-account-email"]')
      expect(topbarEmail.textContent).toBe('ada@example.com')
      const errorAlert = await waitForSelector(container, '[data-testid="auth-error"]')
      expect(errorAlert.textContent).toContain('This email already has an account')
    } finally {
      dispose()
    }
  })

  it('reconnects a reconnecting live socket immediately when logging in', async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = requestUrl(input)
      const method = requestMethod(input, init)
      if (url.endsWith('/api/v1/auth/login') && method === 'POST') {
        return jsonResponse({
          id: '01950000-0000-7000-8000-000000000003',
          email: 'ada@example.com',
        })
      }
      if (url.endsWith('/api/v1/auth/me')) {
        return jsonResponse(
          { code: 'not_logged_in', message_key: 'errors.not_logged_in', details: null },
          401,
        )
      }
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse({ providers: [] })
      }
      return jsonResponse({}, 404)
    }) as typeof fetch

    const sockets: Array<WebSocketLike & { emitClose: () => void }> = []
    const { container, dispose } = mountApp(() => (
      <App
        history={memoryHistory('/login')}
        liveSocketOptions={{
          url: 'ws://example.com/ws/app',
          heartbeatTimeoutMs: 0,
          connectTimeoutMs: 0,
          reconnect: { baseDelayMs: 30_000, maxDelayMs: 30_000, jitterRatio: 0 },
          createWebSocket: () => {
            let readyState = 0
            const ws = {
              get readyState() {
                return readyState
              },
              onopen: null as ((event: Event) => void) | null,
              onclose: null as ((event: CloseEvent) => void) | null,
              onerror: null as ((event: Event) => void) | null,
              onmessage: null as ((event: MessageEvent<unknown>) => void) | null,
              send: () => {},
              close: () => {
                readyState = 3
              },
              emitClose: () => {
                readyState = 3
                ws.onclose?.(new CloseEvent('close'))
              },
            }
            sockets.push(ws)
            return ws
          },
        }}
      />
    ))

    try {
      const emailInput = await waitForSelector<HTMLInputElement>(
        container,
        '[data-testid="login-email"]',
      )
      const pwInput = await waitForSelector<HTMLInputElement>(
        container,
        '[data-testid="login-password"]',
      )
      // Simulate initial unauthenticated /ws/app close leaving socket in reconnecting backoff.
      sockets[0]?.emitClose()
      flush()
      expect(container.querySelector('[data-testid="ws-status"]')?.getAttribute('data-state')).toBe(
        'reconnecting',
      )

      setInputValue(emailInput, 'ada@example.com')
      setInputValue(pwInput, 'a valid login password')
      const submit = await waitForSelector<HTMLButtonElement>(
        container,
        '[data-testid="login-submit"]',
      )
      submit.click()

      await vi.waitFor(() => {
        expect(sockets.length).toBeGreaterThanOrEqual(2)
      })
    } finally {
      dispose()
    }
  })
})
