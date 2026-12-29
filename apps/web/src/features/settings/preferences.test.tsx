import { memoryHistory } from '@solidjs/router'
import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { App } from '../../app/App'
import { clearToasts } from '../../components'
import * as projectsApi from '../projects/api'

interface Account {
  id: string
  email: string
  display_name: string | null
  language: 'en' | 'vi' | null
  theme: 'system' | 'light' | 'dark' | null
}

interface Sent {
  method: string
  path: string
  body: unknown
}

const PASSWORD = 'a long test password'

function accountWith(values: Partial<Account> = {}): Account {
  return {
    id: '01950000-0000-7000-8000-000000000001',
    email: 'ada@example.com',
    display_name: null,
    language: null,
    theme: null,
    ...values,
  }
}

function json(body: unknown, status = 200): Response {
  return new Response(status === 204 ? null : JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  })
}

function failure(status: number, code: string): Response {
  return json({ code, message_key: `errors.${code}`, details: null }, status)
}

/** A server that holds one account. `answer` replaces single routes. */
function fakeServer(options: {
  account: Account
  loggedIn?: boolean
  password?: boolean
  answer?: (request: Sent) => Response | Promise<Response> | undefined
}) {
  let account = options.account
  let loggedIn = options.loggedIn ?? true
  const sent: Sent[] = []

  globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = input instanceof Request ? input : new Request(input.toString(), init)
    const path = new URL(request.url).pathname
    const text = await request.text()
    const entry = { method: request.method, path, body: text ? JSON.parse(text) : undefined }
    sent.push(entry)

    const replaced = options.answer?.(entry)
    if (replaced) return replaced

    switch (`${entry.method} ${path}`) {
      case 'GET /api/v1/auth/me':
        return loggedIn ? json(account) : failure(401, 'not_logged_in')
      case 'PATCH /api/v1/auth/me': {
        const { only_if_unset, ...changes } = entry.body as Partial<Account> & {
          only_if_unset?: boolean
        }
        const set = Object.entries(changes).filter(
          ([key]) => !only_if_unset || account[key as keyof Account] === null,
        )
        account = { ...account, ...Object.fromEntries(set) }
        return json(account)
      }
      case 'GET /api/v1/auth/account':
        return json({ offline_secrets: false, shared_projects: [] })
      case 'POST /api/v1/auth/login':
      case 'POST /api/v1/auth/verify':
        loggedIn = true
        return json(account)
      case 'POST /api/v1/auth/logout':
        loggedIn = false
        return json(null, 204)
      case 'GET /api/v1/auth/identities':
        return json({ password: options.password ?? true, identities: [] })
      case 'GET /api/v1/auth/providers':
        return json({ providers: [] })
      case 'GET /api/v1/auth/sessions':
        return json([])
      default:
        return failure(404, 'not_found')
    }
  }) as typeof fetch

  return {
    saved: () => sent.filter((s) => s.method === 'PATCH').map((s) => s.body),
  }
}

let dispose: (() => void) | undefined

function open(path: string): HTMLDivElement {
  const container = document.createElement('div')
  document.body.appendChild(container)
  const history = memoryHistory(path)
  const stop = render(() => <App history={history} autoConnectSocket={false} />, container)
  dispose = () => {
    stop()
    container.remove()
  }
  return container
}

async function find<T extends HTMLElement>(testId: string): Promise<T> {
  return vi.waitFor(() => {
    flush()
    const el = document.body.querySelector<T>(`[data-testid="${testId}"]`)
    if (!el) throw new Error(`Missing element: ${testId}`)
    return el
  })
}

async function settle(): Promise<void> {
  await new Promise((r) => setTimeout(r, 20))
  flush()
}

async function type(testId: string, value: string): Promise<void> {
  const input = await find<HTMLInputElement>(testId)
  input.value = value
  input.dispatchEvent(new Event('input', { bubbles: true }))
  flush()
}

/** Picks the option with this text in a `Select`. */
async function choose(testId: string, option: string): Promise<void> {
  const root = await find(testId)
  const trigger = root.matches('button') ? root : root.querySelector('button')
  trigger?.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
  const item = await vi.waitFor(() => {
    flush()
    const found = [...document.body.querySelectorAll<HTMLElement>('[role="option"]')].find(
      (el) => el.textContent?.trim() === option,
    )
    if (!found) throw new Error(`Missing option: ${option}`)
    return found
  })
  item.click()
  await settle()
}

/** What the page shows, and what it keeps for the next load. */
function shown() {
  return {
    lang: document.documentElement.lang,
    theme: document.documentElement.dataset.theme,
    storedLocale: window.localStorage.getItem('d2d.locale'),
    storedTheme: window.localStorage.getItem('d2d.theme'),
  }
}

function holdInBrowser(locale: 'en' | 'vi', theme: 'light' | 'dark'): void {
  window.localStorage.setItem('d2d.locale', locale)
  window.localStorage.setItem('d2d.theme', theme)
}

const VI_DARK = { lang: 'vi', theme: 'dark', storedLocale: 'vi', storedTheme: 'dark' }

const originalFetch = globalThis.fetch

beforeEach(() => {
  window.localStorage.clear()
  window.sessionStorage.clear()
  delete document.documentElement.dataset.theme
  vi.spyOn(projectsApi, 'listProjects').mockResolvedValue([])
})

afterEach(async () => {
  dispose?.()
  dispose = undefined
  clearToasts()
  await settle()
  globalThis.fetch = originalFetch
  vi.restoreAllMocks()
})

describe('the account and the browser both hold a choice', () => {
  const account = () => accountWith({ language: 'vi', theme: 'dark' })

  it('takes the account choice on a page load, as after a provider redirect', async () => {
    holdInBrowser('en', 'light')
    const server = fakeServer({ account: account() })
    open('/app')

    await vi.waitFor(() => expect(shown()).toEqual(VI_DARK))
    expect(server.saved()).toEqual([])
  })

  it('takes the account choice at a password login', async () => {
    holdInBrowser('en', 'light')
    const server = fakeServer({ account: account(), loggedIn: false })
    open('/login')

    await type('login-email', 'ada@example.com')
    await type('login-password', PASSWORD)
    ;(await find('login-submit')).click()

    await vi.waitFor(() => expect(shown()).toEqual(VI_DARK))
    expect(server.saved()).toEqual([])
  })
})

describe('the account holds no choice yet', () => {
  it('takes the choice made before registering and saves it', async () => {
    holdInBrowser('vi', 'dark')
    const server = fakeServer({ account: accountWith(), loggedIn: false })
    open('/verify#token=abc123')

    await type('verify-password', PASSWORD)
    await type('verify-confirm-password', PASSWORD)
    ;(await find('verify-submit')).click()
    await find('verify-signed-in')

    await vi.waitFor(() =>
      expect(server.saved()).toEqual([{ only_if_unset: true, language: 'vi', theme: 'dark' }]),
    )
    expect(shown()).toEqual(VI_DARK)
  })

  it('saves only what the account misses, on a page load', async () => {
    holdInBrowser('en', 'dark')
    const server = fakeServer({ account: accountWith({ language: 'vi' }) })
    open('/app')

    await vi.waitFor(() => expect(server.saved()).toEqual([{ only_if_unset: true, theme: 'dark' }]))
    await vi.waitFor(() => expect(shown()).toEqual(VI_DARK))
  })

  it('saves nothing when nothing was chosen in the browser either', async () => {
    const server = fakeServer({ account: accountWith() })
    open('/app')

    await find('topbar-account')
    await settle()
    expect(server.saved()).toEqual([])
    expect(shown()).toMatchObject({ storedLocale: null, storedTheme: null })
  })
})

describe('two quick choices', () => {
  /** A server that answers the first save only when told to. */
  function slowFirstSave() {
    let release = () => {}
    const held = new Promise<void>((resolve) => {
      release = resolve
    })
    let saves = 0
    const account = accountWith({ language: 'en', theme: 'light' })
    const server = fakeServer({
      account,
      answer: ({ method }) => {
        if (method !== 'PATCH' || ++saves > 1) return undefined
        return held.then(() => json({ ...account, theme: 'dark' }))
      },
    })
    return { ...server, release }
  }

  it('sends the second save after the answer to the first', async () => {
    const server = slowFirstSave()
    open('/app')

    await find('topbar-account')
    await choose('theme-select', 'Dark')
    await choose('theme-select', 'System')
    expect(server.saved()).toEqual([{ theme: 'dark' }])

    server.release()
    await vi.waitFor(() => expect(server.saved()).toEqual([{ theme: 'dark' }, { theme: 'system' }]))
    await settle()
    expect(shown().storedTheme).toBe('system')
  })

  it('drops a waiting save at logout', async () => {
    const server = slowFirstSave()
    open('/app')

    await find('topbar-account')
    await choose('theme-select', 'Dark')
    await choose('theme-select', 'System')
    ;(await find('topbar-logout')).click()
    await find('login-page')

    server.release()
    await settle()
    expect(server.saved()).toEqual([{ theme: 'dark' }])
  })
})

describe('personal settings', () => {
  it('keeps a typed name when the top bar changes theme or language', async () => {
    const server = fakeServer({ account: accountWith({ language: 'en', theme: 'light' }) })
    open('/settings')

    await type('settings-display-name', 'Grace')
    await choose('theme-select', 'Dark')
    await vi.waitFor(() => expect(server.saved()).toContainEqual({ theme: 'dark' }))
    await choose('locale-select', 'Vietnamese')
    await vi.waitFor(() => expect(server.saved()).toContainEqual({ language: 'vi' }))
    await settle()

    const name = await find<HTMLInputElement>('settings-display-name')
    expect(name.value).toBe('Grace')
    // The form follows the top bar, so that saving it does not undo the choice.
    ;(await find('settings-personal-save')).click()
    await vi.waitFor(() =>
      expect(server.saved()).toContainEqual({
        display_name: 'Grace',
        language: 'vi',
        theme: 'dark',
      }),
    )
  })

  it('says so when a choice in the top bar is not saved', async () => {
    fakeServer({
      account: accountWith({ language: 'en', theme: 'light' }),
      answer: ({ method }) => (method === 'PATCH' ? failure(500, 'internal_error') : undefined),
    })
    open('/app')

    await find('topbar-account')
    await choose('theme-select', 'Dark')

    await vi.waitFor(() => {
      flush()
      expect(document.body.textContent).toContain('Not saved to your account')
    })
  })

  it('offers a retry when the login methods do not load', async () => {
    let failing = true
    fakeServer({
      account: accountWith(),
      answer: ({ path }) =>
        failing && path === '/api/v1/auth/identities' ? failure(500, 'internal_error') : undefined,
    })
    open('/settings')

    const retry = await find('login-methods-retry')
    expect((await find('login-methods-error')).textContent).toContain(
      'The server encountered an error.',
    )
    expect((await find<HTMLButtonElement>('delete-account-open')).disabled).toBe(true)

    failing = false
    retry.click()
    await vi.waitFor(async () => {
      expect((await find<HTMLButtonElement>('delete-account-open')).disabled).toBe(false)
    })
    expect(document.body.querySelector('[data-testid="login-methods-error"]')).toBeNull()
  })

  it('warns before deletion that an offline runner keeps its passwords', async () => {
    fakeServer({
      account: accountWith(),
      answer: ({ method, path }) =>
        method === 'GET' && path === '/api/v1/auth/account'
          ? json({ offline_secrets: true })
          : undefined,
    })
    open('/settings?tab=personal')

    const openButton = await find<HTMLButtonElement>('delete-account-open')
    await vi.waitFor(() => {
      flush()
      expect(openButton.disabled).toBe(false)
    })
    openButton.click()

    await vi.waitFor(async () => {
      expect((await find('delete-account-dialog')).textContent).toContain(
        'A runner of yours is offline.',
      )
    })
  })

  it('lets an account without a password log in again to delete itself', async () => {
    fakeServer({
      account: accountWith(),
      password: false,
      answer: ({ method }) =>
        method === 'DELETE' ? failure(403, 'reauthentication_required') : undefined,
    })
    open('/settings?tab=personal')

    const openButton = await find<HTMLButtonElement>('delete-account-open')
    await vi.waitFor(() => {
      flush()
      expect(openButton.disabled).toBe(false)
    })
    openButton.click()
    await type('delete-account-email-input', 'ada@example.com')
    ;(await find('delete-account-submit')).click()

    const again = await find('delete-account-login-again')
    expect((await find('delete-account-dialog')).textContent).toContain('Confirm that it is you')
    again.click()

    // Logged out, on the login page, which leads back to the settings.
    await find('login-page')
    await type('login-email', 'ada@example.com')
    await type('login-password', PASSWORD)
    ;(await find('login-submit')).click()
    await find('settings-personal-tab')
  })
})
