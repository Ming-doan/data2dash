import { memoryHistory } from '@solidjs/router'
import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { App } from '../../app/App'
import * as projectsApi from '../projects/api'

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  })
}

const PROJECT_ID = '0195f0c0-0000-7000-8000-000000000001'

describe('SettingsPage', () => {
  beforeEach(() => {
    window.localStorage.clear()
    delete document.documentElement.dataset.theme
    document.documentElement.lang = 'en'
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('hides Project tab on /settings, renders the Runner tab, and saves Personal preferences', async () => {
    let account = {
      id: '01950000-0000-7000-8000-000000000001',
      email: 'ada@example.com',
      display_name: null as string | null,
      language: 'en' as 'en' | 'vi',
      theme: 'system' as 'system' | 'light' | 'dark',
    }

    globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url
      const method = (
        init?.method ?? (input instanceof Request ? input.method : 'GET')
      ).toUpperCase()
      if (url.endsWith('/api/v1/auth/me') && method === 'GET') {
        return jsonResponse(account)
      }
      if (url.endsWith('/api/v1/auth/me') && method === 'PATCH') {
        const raw =
          input instanceof Request ? await input.clone().text() : String(init?.body ?? '{}')
        const body = JSON.parse(raw) as Partial<typeof account>
        account = { ...account, ...body }
        return jsonResponse(account)
      }
      if (url.endsWith('/api/v1/auth/identities')) {
        return jsonResponse({ password: true, identities: [] })
      }
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse({ providers: ['google'] })
      }
      if (url.endsWith('/api/v1/runners')) {
        return jsonResponse([])
      }
      if (url.endsWith('/api/v1/auth/sessions')) {
        return jsonResponse([
          {
            id: '01950000-0000-7000-8000-000000000010',
            user_agent: 'Current Browser',
            created_at: '2026-12-28T20:00:00Z',
            last_used_at: '2026-12-28T21:00:00Z',
            current: true,
          },
        ])
      }
      return jsonResponse({})
    }) as typeof fetch

    vi.spyOn(projectsApi, 'listProjects').mockResolvedValue([])

    const container = document.createElement('div')
    document.body.appendChild(container)
    const dispose = render(
      () => <App history={memoryHistory('/settings')} autoConnectSocket={false} />,
      container,
    )

    try {
      await vi.waitFor(() => {
        flush()
        expect(container.querySelector('[data-testid="settings-personal-tab"]')).toBeTruthy()
      })

      const tabLabels = [...container.querySelectorAll('[role="tab"]')].map((el) =>
        el.textContent?.trim(),
      )
      expect(tabLabels).toEqual(['Runner', 'Personal'])

      const runnerTab = [...container.querySelectorAll('[role="tab"]')].find((el) =>
        el.textContent?.includes('Runner'),
      ) as HTMLElement
      runnerTab.click()
      flush()
      await vi.waitFor(() => {
        flush()
        expect(container.querySelector('[data-testid="runners-empty"]')).toBeTruthy()
      })

      const personalTab = [...container.querySelectorAll('[role="tab"]')].find((el) =>
        el.textContent?.includes('Personal'),
      ) as HTMLElement
      personalTab.click()
      flush()

      const displayInput = container.querySelector(
        '[data-testid="settings-display-name"]',
      ) as HTMLInputElement
      displayInput.value = 'Ada Lovelace'
      displayInput.dispatchEvent(new Event('input', { bubbles: true }))
      flush()

      const saveBtn = container.querySelector(
        '[data-testid="settings-personal-save"]',
      ) as HTMLButtonElement
      saveBtn.click()

      await vi.waitFor(() => {
        flush()
        expect(account.display_name).toBe('Ada Lovelace')
      })
    } finally {
      dispose()
      container.remove()
    }
  })

  it('shows Project tab inside a project and updates project name', async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url
      if (url.endsWith('/api/v1/auth/me')) {
        return jsonResponse({
          id: '01950000-0000-7000-8000-000000000001',
          email: 'ada@example.com',
          display_name: null,
          language: 'en',
          theme: 'system',
        })
      }
      if (url.endsWith('/api/v1/auth/identities')) {
        return jsonResponse({ password: true, identities: [] })
      }
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse({ providers: [] })
      }
      if (url.endsWith('/api/v1/auth/sessions') || url.endsWith('/api/v1/runners')) {
        return jsonResponse([])
      }
      return jsonResponse({})
    }) as typeof fetch

    const project = {
      id: PROJECT_ID,
      name: 'Amber Beacon',
      gradient_seed: '0123456789abcdef0123456789abcdef',
      runner_id: null,
      role: 'owner' as const,
      owner_name: null,
      member_count: 1,
      created_at: '2026-12-28T21:00:00Z',
      updated_at: '2026-12-28T21:00:00Z',
    }
    vi.spyOn(projectsApi, 'listProjects').mockResolvedValue([project])
    vi.spyOn(projectsApi, 'getProject').mockResolvedValue(project)
    vi.spyOn(projectsApi, 'listMembers').mockResolvedValue([])
    vi.spyOn(projectsApi, 'listInvitations').mockResolvedValue([])
    vi.spyOn(projectsApi, 'listMemberLog').mockResolvedValue([])
    const updateSpy = vi
      .spyOn(projectsApi, 'updateProject')
      .mockResolvedValue({ ...project, name: 'Cobalt Beacon' })

    const container = document.createElement('div')
    document.body.appendChild(container)
    const dispose = render(
      () => (
        <App
          history={memoryHistory(`/projects/${PROJECT_ID}/settings`)}
          autoConnectSocket={false}
        />
      ),
      container,
    )

    try {
      await vi.waitFor(() => {
        flush()
        expect(container.querySelector('[data-testid="settings-project-tab"]')).toBeTruthy()
      })

      const tabLabels = [...container.querySelectorAll('[role="tab"]')].map((el) =>
        el.textContent?.trim(),
      )
      expect(tabLabels).toEqual(['Project', 'Runner', 'Personal'])

      const runnerSelect = container.querySelector(
        '[data-testid="settings-project-runner"]',
      ) as HTMLButtonElement
      expect(runnerSelect.disabled).toBe(true)

      const nameInput = container.querySelector(
        '[data-testid="settings-project-name"]',
      ) as HTMLInputElement
      nameInput.value = 'Cobalt Beacon'
      nameInput.dispatchEvent(new Event('input', { bubbles: true }))
      flush()

      const saveBtn = container.querySelector(
        '[data-testid="settings-project-save"]',
      ) as HTMLButtonElement
      saveBtn.click()

      await vi.waitFor(() => {
        flush()
        expect(updateSpy).toHaveBeenCalledWith(PROJECT_ID, { name: 'Cobalt Beacon' })
      })
    } finally {
      dispose()
      container.remove()
    }
  })
})
