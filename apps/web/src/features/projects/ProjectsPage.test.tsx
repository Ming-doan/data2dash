import { memoryHistory } from '@solidjs/router'
import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ApiRequestError } from '../../api/errors'
import { App } from '../../app/App'
import * as authApi from '../auth/api'
import type { Account } from '../auth/api'
import * as runnersApi from '../runners/api'
import type { Project } from './api'
import * as projectsApi from './api'

describe('ProjectsPage', () => {
  afterEach(() => {
    vi.restoreAllMocks()
  })

  it('renders empty state, creates a project in one click plus confirm, and deletes with typed confirmation', async () => {
    const projects: Project[] = []
    vi.spyOn(runnersApi, 'listRunners').mockResolvedValue([])
    vi.spyOn(projectsApi, 'listProjects').mockImplementation(async () => [...projects])
    const createSpy = vi.spyOn(projectsApi, 'createProject').mockImplementation(async (body) => {
      const created: Project = {
        id: '0195f0c0-0000-7000-8000-000000000001',
        name: body.name ?? 'Amber Beacon',
        gradient_seed: '0123456789abcdef0123456789abcdef',
        runner_id: null,
        role: 'owner',
        owner_name: 'Ada Lovelace',
        member_count: 1,
        created_at: '2026-12-28T21:00:00Z',
        updated_at: '2026-12-28T21:00:00Z',
      }
      projects.unshift(created)
      return created
    })
    const deleteSpy = vi.spyOn(projectsApi, 'deleteProject').mockImplementation(async (id) => {
      const idx = projects.findIndex((p) => p.id === id)
      if (idx >= 0) projects.splice(idx, 1)
    })

    const container = document.createElement('div')
    document.body.appendChild(container)
    const dispose = render(
      () => <App history={memoryHistory('/app')} autoConnectSocket={false} />,
      container,
    )

    try {
      await vi.waitFor(() => {
        flush()
        expect(container.querySelector('[data-testid="projects-empty"]')).toBeTruthy()
      })

      const emptyCreateBtn = container.querySelector(
        '[data-testid="projects-empty-create-button"]',
      ) as HTMLButtonElement
      emptyCreateBtn.click()
      await Promise.resolve()
      flush()

      const dialog = document.body.querySelector('[data-testid="create-project-dialog"]')
      expect(dialog).toBeTruthy()

      const nameInput = dialog?.querySelector(
        '[data-testid="create-project-name"]',
      ) as HTMLInputElement
      const initialName = nameInput.value
      expect(initialName).toMatch(/^[A-Z][a-z]+ [A-Z][a-z]+$/)

      const runnerSelect = dialog?.querySelector(
        '[data-testid="create-project-runner"]',
      ) as HTMLButtonElement
      expect(runnerSelect.disabled).toBe(true)

      const submitBtn = dialog?.querySelector(
        '[data-testid="create-project-submit"]',
      ) as HTMLButtonElement
      await vi.waitFor(() => {
        flush()
        expect(submitBtn.disabled).toBe(false)
      })
      submitBtn.click()

      await vi.waitFor(() => {
        flush()
        expect(container.querySelectorAll('[data-testid="project-card"]')).toHaveLength(1)
      })
      expect(createSpy).toHaveBeenCalledWith({ name: initialName })

      const card = container.querySelector('[data-testid="project-card"]') as HTMLElement
      expect(card.textContent).toContain(initialName)
      const gradient = card.querySelector('[data-testid="project-card-gradient"]') as HTMLElement
      expect(gradient.getAttribute('data-gradient-seed')).toBe('0123456789abcdef0123456789abcdef')
      expect(gradient.style.backgroundImage).toContain('linear-gradient(')

      // Open card menu and trigger Delete
      const menuTrigger = card.querySelector(
        '[data-testid="project-card-menu"]',
      ) as HTMLButtonElement
      menuTrigger.dispatchEvent(
        new PointerEvent('pointerdown', { bubbles: true, button: 0, pointerType: 'mouse' }),
      )
      await Promise.resolve()
      flush()

      const deleteMenuItem = [...document.body.querySelectorAll('[role="menuitem"]')].find((el) =>
        el.textContent?.includes('Delete'),
      ) as HTMLElement | undefined
      expect(deleteMenuItem).toBeTruthy()
      deleteMenuItem?.click()

      await vi.waitFor(() => {
        flush()
        expect(document.body.querySelector('[data-testid="delete-project-dialog"]')).toBeTruthy()
      })

      const deleteDialog = document.body.querySelector(
        '[data-testid="delete-project-dialog"]',
      ) as HTMLElement
      const confirmInput = deleteDialog.querySelector(
        '[data-testid="delete-project-confirm-input"]',
      ) as HTMLInputElement
      const deleteSubmit = deleteDialog.querySelector(
        '[data-testid="delete-project-submit"]',
      ) as HTMLButtonElement
      expect(deleteSubmit.disabled).toBe(true)

      confirmInput.value = 'Wrong Name'
      confirmInput.dispatchEvent(new Event('input', { bubbles: true }))
      flush()
      expect(deleteSubmit.disabled).toBe(true)

      confirmInput.value = initialName
      confirmInput.dispatchEvent(new Event('input', { bubbles: true }))
      flush()
      expect(deleteSubmit.disabled).toBe(false)

      deleteSubmit.click()
      await vi.waitFor(() => {
        flush()
        expect(container.querySelector('[data-testid="projects-empty"]')).toBeTruthy()
      })
      expect(deleteSpy).toHaveBeenCalledWith('0195f0c0-0000-7000-8000-000000000001', initialName)
    } finally {
      dispose()
      container.remove()
    }
  })

  it('keeps a click on New project that came before the account', async () => {
    vi.spyOn(runnersApi, 'listRunners').mockResolvedValue([])
    vi.spyOn(projectsApi, 'listProjects').mockResolvedValue([])
    let arrive = (_account: Account) => {}
    vi.spyOn(authApi, 'fetchMe').mockReturnValue(
      new Promise((resolve) => {
        arrive = resolve
      }),
    )

    const container = document.createElement('div')
    document.body.appendChild(container)
    const dispose = render(
      () => <App history={memoryHistory('/app')} autoConnectSocket={false} />,
      container,
    )

    try {
      const create = await vi.waitFor(() => {
        flush()
        const button = container.querySelector<HTMLElement>(
          '[data-testid="projects-create-button"]',
        )
        expect(button).toBeTruthy()
        return button as HTMLElement
      })
      create.click()
      flush()
      arrive({
        id: '0195f0c0-0000-7000-8000-000000000009',
        email: 'ada@example.com',
        display_name: null,
        language: 'en',
        theme: 'system',
      } as Account)

      await vi.waitFor(() => {
        flush()
        expect(container.querySelector('[data-testid="topbar-account"]')).toBeTruthy()
      })
      expect(document.body.querySelector('[data-testid="create-project-dialog"]')).toBeTruthy()
    } finally {
      dispose()
      container.remove()
    }
  })

  it('shows a login prompt without crashing on 401', async () => {
    vi.spyOn(projectsApi, 'listProjects').mockRejectedValue(
      new ApiRequestError(401, {
        code: 'not_logged_in',
        message_key: 'errors.not_logged_in',
        details: null,
      }),
    )

    const container = document.createElement('div')
    document.body.appendChild(container)
    const dispose = render(
      () => <App history={memoryHistory('/app')} autoConnectSocket={false} />,
      container,
    )

    try {
      await vi.waitFor(() => {
        flush()
        expect(container.querySelector('[data-testid="projects-login-prompt"]')).toBeTruthy()
      })
      expect(
        container.querySelector('[data-testid="projects-login-prompt"] a')?.getAttribute('href'),
      ).toBe('/login')
    } finally {
      dispose()
      container.remove()
    }
  })
})
