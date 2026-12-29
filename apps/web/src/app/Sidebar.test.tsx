import { memoryHistory } from '@solidjs/router'
import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import * as projectsApi from '../features/projects/api'
import { App } from './App'

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  })
}

const ACCOUNT = {
  id: '01950000-0000-7000-8000-000000000001',
  email: 'ada@example.com',
  display_name: 'Ada Lovelace',
  language: 'en' as const,
  theme: 'system' as const,
}

const PROJECT_ID = '0195f0c0-0000-7000-8000-000000000001'

describe('Sidebar', () => {
  beforeEach(() => {
    window.localStorage.clear()
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('collapses to icons and shows a tooltip on every sidebar control', async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url
      if (url.endsWith('/api/v1/runners')) return jsonResponse([])
      if (url.endsWith('/api/v1/auth/me')) {
        return jsonResponse(ACCOUNT)
      }
      return jsonResponse({})
    }) as typeof fetch

    vi.spyOn(projectsApi, 'listProjects').mockResolvedValue([
      {
        id: PROJECT_ID,
        name: 'Amber Beacon',
        gradient_seed: '0123456789abcdef0123456789abcdef',
        runner_id: null,
        role: 'owner',
        owner_name: 'Ada Lovelace',
        member_count: 1,
        created_at: '2026-12-28T21:00:00Z',
        updated_at: '2026-12-28T21:00:00Z',
      },
    ])

    const container = document.createElement('div')
    document.body.appendChild(container)
    const dispose = render(
      () => <App history={memoryHistory('/app')} autoConnectSocket={false} />,
      container,
    )

    try {
      await vi.waitFor(() => {
        flush()
        expect(container.querySelector('[data-testid="sidebar"]')).toBeTruthy()
      })

      const sidebar = container.querySelector('[data-testid="sidebar"]') as HTMLElement
      expect(sidebar.getAttribute('data-collapsed')).toBe('false')
      expect(
        container.querySelector('[data-testid="sidebar-account-menu"]')?.textContent,
      ).toContain('Ada Lovelace')
      const sourcesBtn = container.querySelector(
        '[data-testid="sidebar-nav-sources"]',
      ) as HTMLButtonElement
      expect(sourcesBtn.disabled).toBe(true)

      const toggle = container.querySelector('[data-testid="sidebar-toggle"]') as HTMLButtonElement
      toggle.click()
      flush()
      expect(sidebar.getAttribute('data-collapsed')).toBe('true')

      const controls = [...sidebar.querySelectorAll<HTMLElement>('a, button')]
      expect(controls).toHaveLength(6)

      vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
      try {
        for (const control of controls) {
          control.focus()
          await vi.advanceTimersByTimeAsync(200)
          flush()
          const tooltip = document.body.querySelector('[role="tooltip"]')
          expect(tooltip?.textContent?.trim().length).toBeGreaterThan(0)
          control.blur()
          await Promise.resolve()
          flush()
        }
        await vi.advanceTimersByTimeAsync(2000)
      } finally {
        vi.useRealTimers()
      }
    } finally {
      dispose()
      container.remove()
    }
  })

  it('enables Sources inside a project route', async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url
      if (url.endsWith('/api/v1/runners')) return jsonResponse([])
      if (url.endsWith('/api/v1/auth/me')) {
        return jsonResponse(ACCOUNT)
      }
      return jsonResponse({})
    }) as typeof fetch

    vi.spyOn(projectsApi, 'listProjects').mockResolvedValue([
      {
        id: PROJECT_ID,
        name: 'Amber Beacon',
        gradient_seed: '0123456789abcdef0123456789abcdef',
        runner_id: null,
        role: 'owner',
        owner_name: 'Ada Lovelace',
        member_count: 1,
        created_at: '2026-12-28T21:00:00Z',
        updated_at: '2026-12-28T21:00:00Z',
      },
    ])
    vi.spyOn(projectsApi, 'getProject').mockResolvedValue({
      id: PROJECT_ID,
      name: 'Amber Beacon',
      gradient_seed: '0123456789abcdef0123456789abcdef',
      runner_id: null,
      role: 'owner',
      owner_name: 'Ada Lovelace',
      member_count: 1,
      created_at: '2026-12-28T21:00:00Z',
      updated_at: '2026-12-28T21:00:00Z',
    })

    const container = document.createElement('div')
    document.body.appendChild(container)
    const dispose = render(
      () => <App history={memoryHistory(`/projects/${PROJECT_ID}`)} autoConnectSocket={false} />,
      container,
    )

    try {
      await vi.waitFor(() => {
        flush()
        const sourcesLink = container.querySelector('[data-testid="sidebar-nav-sources"]')
        expect(sourcesLink?.tagName).toBe('A')
        expect(sourcesLink?.getAttribute('href')).toBe(`/projects/${PROJECT_ID}/sources`)
      })
    } finally {
      dispose()
      container.remove()
    }
  })
})
