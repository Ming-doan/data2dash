import { memoryHistory } from '@solidjs/router'
import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { ApiRequestError } from '../../api/errors'
import { App } from '../../app/App'
import * as authApi from '../auth/api'
import * as chatApi from '../chat/api'
import * as runnersApi from '../runners/api'
import * as sourcesApi from '../sources/api'
import * as projectsApi from './api'

const PROJECT_ID = '01950000-0000-7000-8000-0000000000b1'

const offline = () =>
  new ApiRequestError(409, {
    code: 'runner_offline',
    message_key: 'errors.runner_offline',
    details: null,
  })

function open(role: projectsApi.ProjectRole) {
  vi.spyOn(authApi, 'fetchMe').mockResolvedValue({
    id: 'u1',
    email: 'ada@example.com',
    display_name: 'Ada',
    language: 'en',
    theme: 'system',
  } as Awaited<ReturnType<typeof authApi.fetchMe>>)
  vi.spyOn(runnersApi, 'listRunners').mockResolvedValue([])
  vi.spyOn(sourcesApi, 'listSources').mockResolvedValue([])
  vi.spyOn(projectsApi, 'listProjects').mockResolvedValue([])
  vi.spyOn(projectsApi, 'getProject').mockResolvedValue({
    id: PROJECT_ID,
    name: 'Sales',
    gradient_seed: '0123456789abcdef0123456789abcdef',
    runner_id: null,
    role,
    owner_name: 'Ada',
    member_count: 2,
    created_at: '2026-12-30T10:00:00Z',
    updated_at: '2026-12-30T10:00:00Z',
  })
  const container = document.createElement('div')
  document.body.appendChild(container)
  return render(
    () => <App history={memoryHistory(`/projects/${PROJECT_ID}`)} autoConnectSocket={false} />,
    container,
  )
}

const find = (testId: string) => document.querySelector<HTMLElement>(`[data-testid="${testId}"]`)

const appears = (testId: string) =>
  vi.waitFor(() => {
    flush()
    expect(find(testId)).not.toBeNull()
  })

describe('ProjectDetailPage dashboards', () => {
  afterEach(() => {
    document.body.innerHTML = ''
    vi.restoreAllMocks()
  })

  it('tells a viewer why there are no dashboards and offers no way to create one', async () => {
    const list = vi.spyOn(chatApi, 'listChats')
    const dispose = open('viewer')
    await appears('dashboards-viewer-notice')
    expect(find('new-dashboard-button')).toBeNull()
    expect(find('new-dashboard-card')).toBeNull()
    expect(list).not.toHaveBeenCalled()
    dispose()
  })

  it('shows a failed list with a retry', async () => {
    const list = vi
      .spyOn(chatApi, 'listChats')
      .mockRejectedValueOnce(offline())
      .mockResolvedValue([])
    const dispose = open('editor')
    await appears('dashboards-error')
    find('dashboards-retry')!.click()
    await appears('new-dashboard-card')
    expect(find('dashboards-error')).toBeNull()
    expect(list).toHaveBeenCalledTimes(2)
    dispose()
  })

  it('shows why a new dashboard could not be created', async () => {
    vi.spyOn(chatApi, 'listChats').mockResolvedValue([])
    vi.spyOn(chatApi, 'createChat').mockRejectedValue(offline())
    const dispose = open('owner')
    await appears('new-dashboard-card')
    find('new-dashboard-card')!.click()
    await appears('dashboard-create-error')
    dispose()
  })
})
