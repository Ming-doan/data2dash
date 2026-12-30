import { memoryHistory } from '@solidjs/router'
import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import type { WebSocketLike } from '../../api/ws'
import { App } from '../../app/App'
import type { Runner } from './api'

const CODE = '7Q2M-0XKD-93TB'
const NEXT_CODE = '4H8N-1PWC-62RF'
const ORIGIN = 'https://data.example.com'
const PROJECT = {
  id: '01950000-0000-7000-8000-0000000000b1',
  name: 'Amber Beacon',
  gradient_seed: '0123456789abcdef0123456789abcdef',
  runner_id: null as string | null,
  role: 'owner',
  owner_name: null,
  member_count: 1,
  created_at: '2026-12-28T21:00:00Z',
  updated_at: '2026-12-28T21:00:00Z',
}

function runner(changes: Partial<Runner> = {}): Runner {
  return {
    id: '01950000-0000-7000-8000-0000000000a1',
    name: 'Laptop',
    status: 'online',
    connected_twice: false,
    created_at: '2026-12-28T20:00:00Z',
    pairing_expires_at: null,
    paired_at: '2026-12-28T20:01:00Z',
    last_seen_at: '2026-12-28T20:02:00Z',
    software: '0.4.0',
    keys: {
      signing_key: 'a',
      sealing_key: 'b',
      sealing_key_signature: 'c',
      fingerprint: 'XHF0-WNXX-FWTN-QMRG-4Q6N',
    },
    projects: [],
    ...changes,
  }
}

const unpaired = () =>
  runner({
    status: 'not_paired',
    paired_at: null,
    last_seen_at: null,
    software: null,
    keys: null,
    pairing_expires_at: '2026-12-28T20:10:00Z',
  })

const NATIVE_LINUX = {
  version: '0.4.0',
  checksums_url: 'https://github.com/Ming-doan/data2dash/releases/download/v0.4.0/SHA256SUMS',
  deb_amd64_url:
    'https://github.com/Ming-doan/data2dash/releases/download/v0.4.0/data2dash-runner_0.4.0-1_amd64.deb',
  deb_arm64_url:
    'https://github.com/Ming-doan/data2dash/releases/download/v0.4.0/data2dash-runner_0.4.0-1_arm64.deb',
  rpm_amd64_url:
    'https://github.com/Ming-doan/data2dash/releases/download/v0.4.0/data2dash-runner-0.4.0-1.x86_64.rpm',
  rpm_arm64_url:
    'https://github.com/Ming-doan/data2dash/releases/download/v0.4.0/data2dash-runner-0.4.0-1.aarch64.rpm',
  attestation_repo: 'Ming-doan/data2dash',
}

/** The server behind the page: the runners, the projects and what the page asked for. */
const server = {
  runners: [] as Runner[],
  projects: [] as (typeof PROJECT)[],
  codeSeconds: 600,
  hasImage: true,
  nativeLinux: NATIVE_LINUX as typeof NATIVE_LINUX | null,
  listFails: false,
  calls: [] as { method: string; path: string; body: unknown }[],
}

function json(body: unknown, status = 200): Response {
  return new Response(status === 204 ? null : JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  })
}

const pairing = (code: string) => ({
  code,
  expires_at: '2026-12-28T20:10:00Z',
  expires_in_seconds: server.codeSeconds,
})

async function answer(request: Request): Promise<Response> {
  const { pathname } = new URL(request.url)
  const text = await request.text()
  const body = text ? JSON.parse(text) : undefined
  server.calls.push({ method: request.method, path: pathname, body })
  const one = server.runners.find((item) => pathname.startsWith(`/api/v1/runners/${item.id}`))

  const route = one ? pathname.replace(one.id, '{id}') : pathname

  switch (`${request.method} ${route}`) {
    case 'GET /api/v1/auth/me':
      return json({
        id: '01950000-0000-7000-8000-000000000001',
        email: 'ada@example.com',
        display_name: null,
        language: 'en',
        theme: 'system',
      })
    case 'GET /api/v1/runners':
      return server.listFails
        ? json({ code: 'internal', message: 'Internal Server Error' }, 500)
        : json(server.runners)
    case 'GET /api/v1/runners/{id}/agent':
      return json({
        agent: 'claude',
        state: 'ready',
        version: '2.1.355',
        minimum_version: '2.1.355',
        login_method: 'claude-plan',
        login_ends_at: '2027-02-20T12:00:00Z',
        ends_soon: false,
      })
    case 'GET /api/v1/runners/install-guide':
      return json({
        server_url: ORIGIN,
        shell: `curl -fsSL ${ORIGIN}/install.sh | sh`,
        powershell: `irm ${ORIGIN}/install.ps1 | iex`,
        has_runner_image: server.hasImage,
        native_linux: server.nativeLinux,
      })
    case 'POST /api/v1/runners': {
      const created = { ...unpaired(), name: body.name }
      server.runners = [...server.runners, created]
      return json({ runner: created, pairing: pairing(CODE) }, 201)
    }
    case 'POST /api/v1/runners/{id}/pairing-code':
      return json(pairing(NEXT_CODE))
    case 'PATCH /api/v1/runners/{id}':
      server.runners = server.runners.map((item) =>
        item === one ? { ...item, name: body.name } : item,
      )
      return json(server.runners[0])
    case 'DELETE /api/v1/runners/{id}':
      server.runners = server.runners.filter((item) => item !== one)
      return json(null, 204)
    case 'GET /api/v1/projects':
      return json(server.projects)
    case 'POST /api/v1/projects': {
      const created = { ...PROJECT, ...body }
      server.projects = [...server.projects, created]
      return json(created, 201)
    }
    case `GET /api/v1/projects/${PROJECT.id}`:
      return json(server.projects[0])
    default:
      return json([], 200)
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
  runnerStatus(runnerId: string, status: string) {
    const data = JSON.stringify({ type: 'runner_status', runner_id: runnerId, status })
    this.onmessage?.({ data } as MessageEvent<unknown>)
  }
}

let container: HTMLElement
let dispose: (() => void) | undefined

function open(path: string) {
  const history = memoryHistory(path)
  dispose = render(
    () => <App history={history} liveSocketOptions={{ createWebSocket: () => new Socket() }} />,
    container,
  )
  return history
}

const find = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`)

/** The projects page, with the account loaded. */
async function openProjects() {
  open('/app')
  await until(() => find('topbar-account'))
}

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

async function click(id: string) {
  const element = await until(() => find(id))
  element.click()
  flush()
}

function type(id: string, value: string) {
  const input = find(id) as HTMLInputElement
  input.value = value
  input.dispatchEvent(new Event('input', { bubbles: true }))
  flush()
}

const rowText = () => find('runner-row')?.textContent ?? ''

describe('Runner settings', () => {
  beforeEach(() => {
    window.localStorage.clear()
    document.documentElement.lang = 'en'
    Object.assign(server, {
      runners: [],
      projects: [],
      codeSeconds: 600,
      hasImage: true,
      nativeLinux: NATIVE_LINUX,
      listFails: false,
      calls: [],
    })
    Socket.current = undefined
    globalThis.fetch = vi.fn((input: RequestInfo | URL, init?: RequestInit) =>
      answer(input instanceof Request ? input : new Request(input, init)),
    ) as typeof fetch
    container = document.createElement('div')
    document.body.appendChild(container)
  })

  afterEach(() => {
    dispose?.()
    document.body.innerHTML = ''
    vi.restoreAllMocks()
  })

  it('lists status, version, last contact, fingerprint and projects', async () => {
    server.runners = [runner({ projects: [{ id: PROJECT.id, name: PROJECT.name }] })]
    open('/settings?tab=runner')

    await until(() => find('runner-row'))
    expect(find('runner-status')?.textContent).toBe('Connected')
    expect(find('runner-version')?.textContent).toBe('0.4.0')
    expect(find('runner-last-seen')?.textContent).toBe('Now')
    expect(find('runner-fingerprint')?.textContent).toBe('XHF0-WNXX-FWTN-QMRG-4Q6N')
    const link = find('runner-projects')?.querySelector('a')
    expect(link?.textContent).toBe(PROJECT.name)
    expect(link?.getAttribute('href')).toBe(`/projects/${PROJECT.id}`)
    expect(find('runner-banner')).toBeNull()
  })

  it.each([
    [{ status: 'offline' as const }, 'Laptop is offline', 'data2dash start'],
    [{ status: 'update_needed' as const }, 'Laptop must be updated', 'data2dash update'],
    [{ connected_twice: true }, 'Laptop is connected twice', 'revoke the runner'],
  ])('says what is wrong and the next step: %o', async (changes, title, step) => {
    server.runners = [runner(changes)]
    open('/settings?tab=runner')

    const banner = await until(() => find('runner-banner'))
    expect(banner.textContent).toContain(title)
    expect(banner.textContent).toContain(step)
  })

  it('shows the commands of the server and the code once, never in the address or storage', async () => {
    const log = vi.spyOn(console, 'log')
    const history = open('/settings?tab=runner')
    const visited: string[] = []
    history.listen(() => visited.push(history.get().toString()))

    await click('runner-add')
    await click('runner-name-submit')

    await until(() => find('install-shell'))
    expect(find('install-shell')?.textContent).toBe(`curl -fsSL ${ORIGIN}/install.sh | sh`)
    const linuxSystemd = await until(() =>
      [...document.querySelectorAll<HTMLElement>('[role="tab"]')].find(
        (tab) => tab.textContent === 'Linux (systemd)',
      ),
    )
    linuxSystemd.click()
    await until(() => find('install-native-linux'))
    expect(find('install-native-deb')?.textContent).toContain('dpkg --print-architecture')
    expect(find('install-native-deb')?.textContent).toContain('data2dash-runner_0.4.0-1_')
    expect(find('install-native-deb')?.textContent).toContain(
      `sudo data2dash setup --server-url ${ORIGIN}`,
    )
    expect(find('install-native-rpm')?.textContent).toContain('uname -m')
    expect(find('install-native-rpm')?.textContent).toContain('data2dash-runner-0.4.0-1.')
    expect(find('install-native-attest')?.textContent).toContain(
      'gh attestation verify data2dash-runner_* --repo Ming-doan/data2dash',
    )

    const powershell = await until(() =>
      [...document.querySelectorAll<HTMLElement>('[role="tab"]')].find(
        (tab) => tab.textContent === 'Windows PowerShell',
      ),
    )
    powershell.click()
    await until(() => find('install-powershell'))
    expect(find('install-powershell')?.textContent).toBe(`irm ${ORIGIN}/install.ps1 | iex`)
    expect(find('pairing-code')?.textContent).toBe(CODE)
    expect(find('guide-connection')?.textContent).toContain('wrong, used or too old')

    const signIn = find('sign-in-choices')?.textContent
    for (const words of [
      'Claude plan',
      'Anthropic Console account',
      'Anthropic API key',
      'OpenAI API key (recommended)',
      'device code login',
      'Another provider',
      'the deployment name',
      'data2dash login',
    ]) {
      expect(signIn).toContain(words)
    }
    const commands = find('runner-commands')?.textContent
    expect(commands).toContain('data2dash stop')
    expect(commands).toContain('All data is kept, unless you use --prune')

    expect(visited.join()).not.toContain(CODE)
    expect(JSON.stringify({ ...window.localStorage })).not.toContain(CODE)
    expect(JSON.stringify(log.mock.calls)).not.toContain(CODE)
    expect(JSON.stringify(server.calls)).not.toContain(CODE)

    await click('guide-close')
    await until(() => !find('connect-guide'))
    expect(document.body.textContent).not.toContain(CODE)
  })

  it('tells what to do when the code expired, and replaces it', async () => {
    server.codeSeconds = 1
    open('/settings?tab=runner')
    await click('runner-add')
    await click('runner-name-submit')
    await until(() => find('pairing-code'))

    const expired = await until(() => find('guide-expired'))
    expect(expired.textContent).toContain('Get a new code and type it in the terminal')
    expect(find('pairing-code')).toBeNull()

    server.codeSeconds = 600
    await click('guide-new-code')
    await until(() => find('pairing-code')?.textContent === NEXT_CODE)
    expect(find('guide-expired')).toBeNull()
  })

  it('gives a new code to a runner that is not paired', async () => {
    server.runners = [unpaired()]
    open('/settings?tab=runner')

    await click('runner-connect')

    await until(() => find('pairing-code')?.textContent === NEXT_CODE)
  })

  it('warns that the installer stops when the server offers no runner image', async () => {
    server.hasImage = false
    open('/settings?tab=runner')
    await click('runner-add')
    await click('runner-name-submit')

    const warning = await until(() => find('runner-no-image'))
    expect(warning.textContent).toContain('D2D_RUNNER_IMAGE')
  })

  it('shows a fallback setup command in Linux (systemd) when packages are not configured', async () => {
    server.nativeLinux = null
    open('/settings?tab=runner')
    await click('runner-add')
    await click('runner-name-submit')

    const linuxSystemd = await until(() =>
      [...document.querySelectorAll<HTMLElement>('[role="tab"]')].find(
        (tab) => tab.textContent === 'Linux (systemd)',
      ),
    )
    linuxSystemd.click()
    const unavailable = await until(() => find('native-packages-unavailable'))
    expect(unavailable.textContent).toContain('native package links')
    expect(find('install-native-fallback')?.textContent).toBe(
      `sudo data2dash setup --server-url ${ORIGIN}`,
    )
  })

  it('follows the runner over the websocket, without a reload', async () => {
    open('/settings?tab=runner')
    await until(() => Socket.current)
    Socket.current?.open()
    await click('runner-add')
    await click('runner-name-submit')
    await until(() => find('pairing-code'))
    const { id } = runner()

    server.runners = [runner({ status: 'offline' })]
    Socket.current?.runnerStatus(id, 'offline')
    const paired = await until(() => find('guide-paired'))
    expect(paired.textContent).toContain('Finish the sign-in in the terminal')
    expect(paired.textContent).toContain('XHF0-WNXX-FWTN-QMRG-4Q6N')
    expect(find('pairing-code')).toBeNull()

    server.runners = [runner()]
    Socket.current?.runnerStatus(id, 'online')
    await until(() => find('guide-connected'))
    expect(rowText()).toContain('Connected')

    await click('guide-done')
    await until(() => !find('connect-guide'))
  })

  const settle = () => new Promise((resolve) => setTimeout(resolve, 1200))

  async function pairingStep() {
    open('/settings?tab=runner')
    await until(() => Socket.current)
    Socket.current?.open()
    await click('runner-add')
    await click('runner-name-submit')
    await until(() => find('pairing-code'))
  }

  /** The pairing step of the installer connects for a moment and leaves. */
  async function connectsForAMoment() {
    server.runners = [runner()]
    Socket.current?.runnerStatus(runner().id, 'online')
    await until(() => find('runner-status')?.textContent === 'Connected')
    server.runners = [runner({ status: 'offline' })]
    Socket.current?.runnerStatus(runner().id, 'offline')
    await until(() => find('runner-status')?.textContent === 'Offline')
  }

  it.each([
    ['fails', async () => json({ code: 'internal' }, 500)],
    ['does not answer', () => new Promise<Response>(() => {})],
  ])('does not say connected when the read after the pairing step %s', async (_case, broken) => {
    await pairingStep()
    server.runners = [runner()]
    Socket.current?.runnerStatus(runner().id, 'online')
    await until(() => find('runner-status')?.textContent === 'Connected')

    globalThis.fetch = vi.fn(broken) as typeof fetch
    Socket.current?.runnerStatus(runner().id, 'offline')
    await until(() => find('runner-status')?.textContent === 'Offline')
    await settle()
    flush()

    expect(find('guide-connected')).toBeNull()
    expect(find('guide-paired')).not.toBeNull()
  })

  it('does not tell to start the runner while its first sign-in runs', async () => {
    await pairingStep()

    await connectsForAMoment()

    expect(find('guide-paired')).not.toBeNull()
    expect(find('runner-banner')).toBeNull()
    expect(document.body.textContent).not.toContain('data2dash logs')

    // Without the guide, nothing else says what to do.
    await click('guide-close')
    await until(() => find('runner-banner')?.textContent?.includes('data2dash start'))
  })

  it('counts a connection only when it stays, then warns when it is lost', async () => {
    await pairingStep()

    await connectsForAMoment()
    await settle()
    flush()
    expect(find('guide-connected')).toBeNull()

    server.runners = [runner()]
    Socket.current?.runnerStatus(runner().id, 'online')
    await until(() => find('runner-status')?.textContent === 'Connected')
    expect(find('guide-connected')).toBeNull()
    await until(() => find('guide-connected'))

    server.runners = [runner({ status: 'offline' })]
    Socket.current?.runnerStatus(runner().id, 'offline')
    await until(() => !find('guide-connected'))
    expect(find('guide-paired')).toBeNull()
    expect(find('runner-row')?.textContent).toContain('Laptop is offline')
  })

  it('keeps the code of a new runner when the list cannot be read, and retries', async () => {
    open('/settings?tab=runner')
    await until(() => find('runners-empty'))
    server.listFails = true

    await click('runner-add')
    await click('runner-name-submit')

    await until(() => find('runners-retry'))
    expect(find('pairing-code')?.textContent).toBe(CODE)
    expect(find('guide-connection')?.textContent).not.toContain('This runner was removed')
    expect(find('runner-row')).not.toBeNull()
    expect(document.body.textContent).toContain('Could not load your runners')

    server.listFails = false
    await click('runners-retry')

    await until(() => !find('runners-retry'))
    expect(find('pairing-code')?.textContent).toBe(CODE)
  })

  it('creates no project while the runners cannot be read, and retries', async () => {
    server.runners = [runner()]
    server.listFails = true
    await openProjects()

    await click('projects-create-button')
    await until(() => find('runners-retry'))
    const dialog = find('create-project-dialog')
    expect(dialog?.textContent).toContain('Could not load your runners')
    expect(dialog?.textContent).not.toContain('No runners yet')
    expect(dialog?.textContent).not.toContain('Connect a runner')
    await click('create-project-submit')
    expect(server.calls.some((call) => call.method === 'POST')).toBe(false)

    server.listFails = false
    await click('runners-retry')
    await until(() => find('create-project-runner')?.textContent?.includes('Laptop'))
    await click('create-project-submit')

    await until(() => find('project-card-runner')?.textContent === 'Laptop')
    const created = server.calls.find((call) => call.method === 'POST')
    expect(created?.body).toMatchObject({ runner_id: runner().id })
  })

  it('keeps the newest answer when an older one arrives late', async () => {
    server.runners = [runner({ status: 'offline' })]
    let release: (() => void) | undefined
    const plain = globalThis.fetch
    let holdNext = false
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const response = await plain(input, init)
      if (holdNext) {
        holdNext = false
        await new Promise<void>((resolve) => {
          release = resolve
        })
      }
      return response
    }) as typeof fetch
    open('/settings?tab=runner')
    await until(() => Socket.current)
    Socket.current?.open()
    await until(() => find('runner-row'))

    holdNext = true
    Socket.current?.runnerStatus(runner().id, 'offline')
    await until(() => release)
    server.runners = [runner()]
    Socket.current?.runnerStatus(runner().id, 'online')
    await until(() => find('runner-status')?.textContent === 'Connected')
    release?.()
    await new Promise((resolve) => setTimeout(resolve, 20))
    flush()

    expect(find('runner-status')?.textContent).toBe('Connected')
  })

  it('renames after a confirmation', async () => {
    server.runners = [runner()]
    open('/settings?tab=runner')

    await click('runner-rename')
    await until(() => find('runner-name-input'))
    type('runner-name-input', 'Server')
    await click('runner-name-submit')

    await until(() => rowText().includes('Server'))
    expect(server.calls).toContainEqual({
      method: 'PATCH',
      path: `/api/v1/runners/${runner().id}`,
      body: { name: 'Server' },
    })
  })

  it('revokes only after a confirmation that names the projects', async () => {
    server.runners = [runner({ projects: [{ id: PROJECT.id, name: PROJECT.name }] })]
    open('/settings?tab=runner')

    await click('runner-revoke')
    const projects = await until(() => find('revoke-projects'))
    expect(projects.textContent).toBe(PROJECT.name)
    expect(server.calls.some((call) => call.method === 'DELETE')).toBe(false)

    await click('revoke-runner-submit')

    await until(() => find('runners-empty'))
    expect(server.calls.filter((call) => call.method === 'DELETE')).toHaveLength(1)
  })

  it('offers the runner when a project is created', async () => {
    server.runners = [runner()]
    await openProjects()

    await click('projects-create-button')
    await until(() => find('create-project-runner')?.textContent?.includes('Laptop'))
    await click('create-project-submit')

    await until(() => find('project-card-runner')?.textContent === 'Laptop')
    const created = server.calls.find((call) => call.method === 'POST')
    expect(created?.body).toMatchObject({ runner_id: runner().id })
  })

  it('shows the owner of a project that its runner is offline', async () => {
    server.runners = [runner({ status: 'offline' })]
    server.projects = [{ ...PROJECT, runner_id: runner().id }]
    open(`/projects/${PROJECT.id}`)

    const banner = await until(() => find('runner-banner'))
    expect(banner.textContent).toContain('Laptop is offline')
  })

  it('shows nothing of the runner to a member of the project', async () => {
    server.projects = [{ ...PROJECT, role: 'editor', runner_id: runner().id }]
    open(`/projects/${PROJECT.id}`)

    await until(() => find('project-detail-page'))
    await new Promise((resolve) => setTimeout(resolve, 20))
    flush()

    expect(find('runner-banner')).toBeNull()
    expect(find('login-ends-banner')).toBeNull()
    // The member has no runner, so no runner is asked about its sign-in.
    expect(server.calls.some((call) => call.path.endsWith('/agent'))).toBe(false)
  })
})
