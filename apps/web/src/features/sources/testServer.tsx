import { memoryHistory } from '@solidjs/router'
import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { expect, vi } from 'vitest'
import type { WebSocketLike } from '../../api/ws'
import { App } from '../../app/App'
import type { Connector, TestResult } from './api'

export const PROJECT_ID = '01950000-0000-7000-8000-0000000000b1'
export const RUNNER_ID = '01950000-0000-7000-8000-0000000000a1'
export const SOURCE_ID = '01950000-0000-7000-8000-0000000000c1'
export const NEW_PATH = `/projects/${PROJECT_ID}/sources/new`

export const passed: TestResult = {
  ok: true,
  server_version: '17.2',
  latency_ms: 4,
  warnings: [],
  error: null,
}

interface Call {
  method: string
  path: string
  url: string
  text: string
  body: unknown
  signal: AbortSignal
}

/** The server behind the page. A test changes what it holds and reads what was asked. */
export function fakeServer(keys: unknown) {
  const server = {
    role: 'owner',
    runnerStatus: 'online',
    connectors: [] as Connector[],
    sources: [] as unknown[],
    calls: [] as Call[],
    /** Answers that replace the usual ones, by `METHOD /path` below the project. */
    answers: {} as Record<string, (call: Call) => Response | Promise<Response>>,
    /** The requests with a body, as text: where no password may be. */
    sent: () => server.calls.map((call) => `${call.url} ${call.text}`).join('\n'),
    called: (route: string) =>
      server.calls.filter((call) => `${call.method} ${call.path}` === route),
  }

  const source = () => ({
    id: SOURCE_ID,
    project_id: PROJECT_ID,
    runner_id: RUNNER_ID,
    name: 'Saved',
    kind: 'postgres',
    config: {},
    warnings: [],
    discovery_status: 'succeeded',
    discovery_error_code: null,
    last_discovered_at: null,
    created_at: '2026-12-29T10:00:00Z',
    updated_at: '2026-12-29T10:00:00Z',
  })

  const usual = (route: string): Response => {
    switch (route) {
      case 'GET /api/v1/auth/me':
        return json({
          id: '01950000-0000-7000-8000-000000000001',
          email: 'ada@example.com',
          display_name: null,
          language: 'en',
          theme: 'system',
        })
      case 'GET /api/v1/runners':
        return json([
          {
            id: RUNNER_ID,
            name: 'Laptop',
            status: server.runnerStatus,
            connected_twice: false,
            created_at: '2026-12-29T09:00:00Z',
            pairing_expires_at: null,
            paired_at: '2026-12-29T09:01:00Z',
            last_seen_at: '2026-12-29T09:02:00Z',
            software: '0.4.0',
            keys,
            projects: [],
          },
        ])
      case 'GET project':
        return json({
          id: PROJECT_ID,
          name: 'Amber Beacon',
          gradient_seed: '0123456789abcdef0123456789abcdef',
          runner_id: RUNNER_ID,
          role: server.role,
          owner_name: null,
          member_count: 1,
          created_at: '2026-12-29T09:00:00Z',
          updated_at: '2026-12-29T09:00:00Z',
        })
      case 'GET connectors':
        return json(server.connectors)
      case 'GET sources':
        return json(server.sources)
      case 'POST sources/test':
        return json(passed)
      case 'POST sources':
        return json(source(), 201)
      case `GET sources/${SOURCE_ID}`:
        return json(source())
      case `GET sources/${SOURCE_ID}/selection`:
        return json({ schemas: [], tables: [] })
      case `PUT sources/${SOURCE_ID}/selection`:
        return json(null, 204)
      default:
        return json([])
    }
  }

  globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = input instanceof Request ? input : new Request(input, init)
    const url = new URL(request.url)
    const text = request.headers.get('content-type')?.includes('json')
      ? await request.clone().text()
      : ''
    const base = `/api/v1/projects/${PROJECT_ID}`
    const path =
      url.pathname === base
        ? 'project'
        : url.pathname.startsWith(`${base}/`)
          ? url.pathname.slice(base.length + 1)
          : url.pathname
    const call: Call = {
      method: request.method,
      path,
      url: request.url,
      text,
      body: text ? JSON.parse(text) : undefined,
      signal: request.signal,
    }
    server.calls.push(call)
    const route = `${call.method} ${path}`
    return server.answers[route]?.(call) ?? usual(route)
  }) as typeof fetch

  return server
}

export function json(body: unknown, status = 200): Response {
  return new Response(status === 204 ? null : JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  })
}

class Socket implements WebSocketLike {
  readyState = 0
  onopen: ((event: Event) => void) | null = null
  onclose: ((event: CloseEvent) => void) | null = null
  onerror: ((event: Event) => void) | null = null
  onmessage: ((event: MessageEvent<unknown>) => void) | null = null
  send() {}
  close() {}
}

export function openPage(path: string) {
  const container = document.body.appendChild(document.createElement('div'))
  const history = memoryHistory(path)
  const dispose = render(
    () => <App history={history} liveSocketOptions={{ createWebSocket: () => new Socket() }} />,
    container,
  )
  return () => {
    dispose()
    container.remove()
  }
}

export const find = (id: string) => document.querySelector<HTMLElement>(`[data-testid="${id}"]`)

export const pageText = () => document.body.textContent ?? ''

export async function until<T>(read: () => T | null | undefined | false): Promise<T> {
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

export async function click(element: () => Element | null | undefined) {
  const found = await until(
    () => element() && !(element() as HTMLButtonElement).disabled && element(),
  )
  ;(found as HTMLElement).click()
  flush()
}

export const button = (name: string) =>
  [...document.querySelectorAll('button')].find((item) => item.textContent?.trim() === name)

/** The input of a field of the form, by the key that the connector gives it. */
export const input = (key: string) =>
  find(`field-${key}`)?.querySelector<HTMLInputElement>('input, textarea')

export function type(element: Element | null | undefined, value: string) {
  const target = element as HTMLInputElement
  target.value = value
  target.dispatchEvent(new Event('input', { bubbles: true }))
  flush()
}

export const byLabel = (label: string) =>
  [...document.querySelectorAll('label')].find(
    (item) => item.textContent?.replace('*', '').trim() === label,
  )?.control as HTMLInputElement | null | undefined
