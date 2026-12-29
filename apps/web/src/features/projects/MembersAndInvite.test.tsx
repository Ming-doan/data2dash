import { memoryHistory } from '@solidjs/router'
import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { App } from '../../app/App'
import * as projectsApi from './api'

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(status === 204 ? null : JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  })
}

const PROJECT_ID = '0195f0c0-0000-7000-8000-000000000001'

describe('Shared projects, members, and invitations UI', () => {
  beforeEach(() => {
    window.localStorage.clear()
    window.sessionStorage.clear()
  })

  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('shows role and owner display name on shared project cards without emails', async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url
      if (url.endsWith('/api/v1/runners')) return jsonResponse([])
      if (url.endsWith('/api/v1/auth/me')) {
        return jsonResponse({
          id: '01950000-0000-7000-8000-000000000002',
          email: 'bob@example.com',
          display_name: 'Bob',
          language: 'en',
          theme: 'system',
        })
      }
      return jsonResponse({})
    }) as typeof fetch

    vi.spyOn(projectsApi, 'listProjects').mockResolvedValue([
      {
        id: PROJECT_ID,
        name: 'Shared Revenue',
        gradient_seed: '0123456789abcdef0123456789abcdef',
        runner_id: null,
        role: 'editor',
        owner_name: 'Ada Lovelace',
        member_count: 2,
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
        expect(container.querySelector('[data-testid="project-card-shared"]')).toBeTruthy()
      })
      expect(container.querySelector('[data-testid="project-card-role"]')?.textContent).toBe(
        'Editor',
      )
      expect(container.querySelector('[data-testid="project-card-owner"]')?.textContent).toContain(
        'Ada Lovelace',
      )
      expect(container.textContent).not.toContain('ada@example.com')
    } finally {
      dispose()
      container.remove()
    }
  })

  it('hides emails and owner controls from non-owner members and shows Leave button', async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url
      if (url.endsWith('/api/v1/runners')) return jsonResponse([])
      if (url.endsWith('/api/v1/auth/me')) {
        return jsonResponse({
          id: '01950000-0000-7000-8000-000000000002',
          email: 'bob@example.com',
          display_name: 'Bob',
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
      if (url.endsWith('/api/v1/auth/sessions')) {
        return jsonResponse([])
      }
      return jsonResponse({})
    }) as typeof fetch

    const project: projectsApi.Project = {
      id: PROJECT_ID,
      name: 'Shared Revenue',
      gradient_seed: '0123456789abcdef0123456789abcdef',
      runner_id: null,
      role: 'viewer',
      owner_name: 'Ada Lovelace',
      member_count: 2,
      created_at: '2026-12-28T21:00:00Z',
      updated_at: '2026-12-28T21:00:00Z',
    }
    vi.spyOn(projectsApi, 'listProjects').mockResolvedValue([project])
    vi.spyOn(projectsApi, 'getProject').mockResolvedValue(project)
    vi.spyOn(projectsApi, 'listMembers').mockResolvedValue([
      {
        id: '01950000-0000-7000-8000-000000000010',
        user_id: '01950000-0000-7000-8000-000000000001',
        role: 'owner',
        display_name: 'Ada Lovelace',
        email: null,
        created_at: '2026-12-28T21:00:00Z',
      },
      {
        id: '01950000-0000-7000-8000-000000000011',
        user_id: '01950000-0000-7000-8000-000000000002',
        role: 'viewer',
        display_name: 'Bob',
        email: null,
        created_at: '2026-12-28T21:05:00Z',
      },
    ])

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
        expect(container.querySelectorAll('[data-testid="member-row"]')).toHaveLength(2)
      })
      expect(container.querySelector('[data-testid="invite-email-input"]')).toBeNull()
      expect(container.querySelector('[data-testid="member-email"]')).toBeNull()
      expect(container.querySelector('[data-testid="settings-project-delete"]')).toBeNull()
      expect(container.querySelector('[data-testid="leave-project-open"]')).toBeTruthy()
    } finally {
      dispose()
      container.remove()
    }
  })

  it('names shared projects in DeleteAccountDialog', async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url
      if (url.endsWith('/api/v1/runners')) return jsonResponse([])
      if (url.endsWith('/api/v1/auth/me')) {
        return jsonResponse({
          id: '01950000-0000-7000-8000-000000000001',
          email: 'ada@example.com',
          display_name: 'Ada Lovelace',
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
      if (url.endsWith('/api/v1/auth/sessions')) {
        return jsonResponse([])
      }
      if (url.endsWith('/api/v1/auth/account')) {
        return jsonResponse({
          offline_secrets: false,
          shared_projects: [{ id: PROJECT_ID, name: 'Team Workspace', member_count: 3 }],
        })
      }
      return jsonResponse({})
    }) as typeof fetch

    vi.spyOn(projectsApi, 'listProjects').mockResolvedValue([])

    const container = document.createElement('div')
    document.body.appendChild(container)
    const dispose = render(
      () => <App history={memoryHistory('/settings?tab=personal')} autoConnectSocket={false} />,
      container,
    )

    try {
      await vi.waitFor(() => {
        flush()
        const btn = container.querySelector(
          '[data-testid="delete-account-open"]',
        ) as HTMLButtonElement | null
        expect(btn && !btn.disabled).toBe(true)
      })

      ;(container.querySelector('[data-testid="delete-account-open"]') as HTMLButtonElement).click()

      await vi.waitFor(() => {
        flush()
        expect(
          document.body.querySelector('[data-testid="delete-account-shared-projects"]'),
        ).toBeTruthy()
      })
      expect(
        document.body.querySelector('[data-testid="delete-account-shared-projects"]')?.textContent,
      ).toContain('Team Workspace')
    } finally {
      dispose()
      container.remove()
    }
  })

  it('preserves invitation fragment token across login and register navigation', async () => {
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === 'string' ? input : input instanceof URL ? input.href : input.url
      if (url.endsWith('/api/v1/runners')) return jsonResponse([])
      if (url.endsWith('/api/v1/auth/me')) {
        return jsonResponse(
          { code: 'not_logged_in', message_key: 'errors.not_logged_in', details: null },
          401,
        )
      }
      if (url.endsWith('/api/v1/auth/providers')) {
        return jsonResponse({ providers: [] })
      }
      return jsonResponse({})
    }) as typeof fetch

    const token = 'deadbeefcafebabe'
    const container = document.createElement('div')
    document.body.appendChild(container)
    const dispose = render(
      () => <App history={memoryHistory(`/invite#token=${token}`)} autoConnectSocket={false} />,
      container,
    )

    try {
      await vi.waitFor(() => {
        flush()
        expect(container.querySelector('[data-testid="invite-guest"]')).toBeTruthy()
      })

      const loginHref = container
        .querySelector('[data-testid="invite-login"]')
        ?.getAttribute('href')
      const registerHref = container
        .querySelector('[data-testid="invite-register"]')
        ?.getAttribute('href')
      expect(loginHref).toContain(`/login?next=%2Finvite#token=${token}`)
      expect(registerHref).toContain(`/register?next=%2Finvite#token=${token}`)
    } finally {
      dispose()
      container.remove()
    }
  })
})
