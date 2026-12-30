import { useNavigate, useParams } from '@solidjs/router'
import { createEffect, createMemo, createSignal, Errored, For, Loading, Show } from 'solid-js'
import IconArrowLeft from '~icons/lucide/arrow-left'
import IconLayoutDashboard from '~icons/lucide/layout-dashboard'
import IconPlus from '~icons/lucide/plus'
import IconSettings from '~icons/lucide/settings'
import IconTrash2 from '~icons/lucide/trash-2'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { NotFoundPage } from '../../app/NotFoundPage'
import { Badge, Button, type ScrollingTabItem, ScrollingTabStrip, Skeleton } from '../../components'
import { seedGradient } from '../../design/seedGradient'
import { useI18n } from '../../i18n/context'
import { type ChatSummary, createChat, listChats } from '../chat/api'
import { ChatPane } from '../chat/ChatPane'
import { getRunnerAgent, type RunnerAgent } from '../runners/agentApi'
import { ProjectRunner } from '../runners/ProjectRunner'
import { createRunnerList } from '../runners/runnerList'
import { listSources } from '../sources/api'
import { getProject, type ProjectRole } from './api'
import { DeleteProjectDialog } from './DeleteProjectDialog'
import { notifyProjectsChanged, projectsRevision } from './projectEvents'

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i
const DASHBOARDS_TAB_ID = 'dashboards'

function roleLabel(t: ReturnType<typeof useI18n>['t'], role: ProjectRole): string {
  switch (role) {
    case 'owner':
      return t('projects.roles.owner')
    case 'editor':
      return t('projects.roles.editor')
    case 'viewer':
      return t('projects.roles.viewer')
  }
}

function ProjectDetailContent(props: { projectId: string; dashboardId?: string | undefined }) {
  const { t } = useI18n()
  const navigate = useNavigate()
  const [reloadCount, setReloadCount] = createSignal(0)
  const [deleting, setDeleting] = createSignal(false)
  const [chats, setChats] = createSignal<ChatSummary[]>([])
  const [openDashboardIds, setOpenDashboardIds] = createSignal<string[]>([])
  const [creating, setCreating] = createSignal(false)
  const [createError, setCreateError] = createSignal<unknown>(null)
  const [chatsError, setChatsError] = createSignal<unknown>(null)
  const [chatsReload, setChatsReload] = createSignal(0)
  const [sourcesCount, setSourcesCount] = createSignal<number>(1)
  const [agent, setAgent] = createSignal<RunnerAgent | undefined>(undefined)

  const project = createMemo(async () => {
    reloadCount()
    projectsRevision()
    return getProject(props.projectId)
  })

  const runners = createRunnerList(() => {
    try {
      return project().role === 'owner'
    } catch {
      return false
    }
  })

  const runnerOnline = () => {
    try {
      const p = project()
      if (!p.runner_id) return false
      if (p.role !== 'owner') return true
      const found = runners.runners()?.find((r) => r.id === p.runner_id)
      return found ? found.status === 'online' : true
    } catch {
      return true
    }
  }

  // Every chat route needs the right to run queries, which a viewer does not have.
  const canChat = () => {
    try {
      return project().role !== 'viewer'
    } catch {
      return false
    }
  }

  createEffect(
    () => [canChat() ? props.projectId : null, chatsReload()] as const,
    ([projectId]) => {
      setChatsError(null)
      if (!projectId) {
        setChats([])
        return
      }
      void listChats(projectId)
        .then((list) => setChats(list))
        .catch((error: unknown) => setChatsError(() => error))
    },
  )

  createEffect(
    () => props.projectId,
    (projectId) => {
      void listSources(projectId)
        .then((list) => setSourcesCount(list.length))
        .catch(() => setSourcesCount(1))
    },
  )

  createEffect(
    () => {
      try {
        const p = project()
        return p.role === 'owner' && p.runner_id && runnerOnline() ? p.runner_id : null
      } catch {
        return null
      }
    },
    (runnerId) => {
      if (!runnerId) {
        setAgent(undefined)
        return
      }
      void getRunnerAgent(runnerId)
        .then((info) => setAgent(info))
        .catch(() => setAgent(undefined))
    },
  )

  createEffect(
    () => props.dashboardId,
    (dashId) => {
      if (dashId && !openDashboardIds().includes(dashId)) {
        setOpenDashboardIds((prev) => [...prev, dashId])
      }
    },
  )

  const activeTabId = () => props.dashboardId ?? DASHBOARDS_TAB_ID

  const tabs = createMemo<ScrollingTabItem[]>(() => {
    const items: ScrollingTabItem[] = [
      { id: DASHBOARDS_TAB_ID, label: t('projects.detail.dashboardsTab') },
    ]
    const chatMap = new Map(chats().map((c) => [c.dashboard_id, c]))
    for (const dashId of openDashboardIds()) {
      const chat = chatMap.get(dashId)
      if (chat) {
        items.push({ id: chat.dashboard_id, label: chat.title })
      }
    }
    return items
  })

  const activeChatId = createMemo(() => {
    const dashId = props.dashboardId
    if (!dashId) return undefined
    return chats().find((c) => c.dashboard_id === dashId || c.id === dashId)?.id
  })

  const handleSelectTab = (id: string) => {
    if (id === DASHBOARDS_TAB_ID) {
      navigate(`/projects/${props.projectId}`)
    } else {
      navigate(`/projects/${props.projectId}/dashboards/${id}`)
    }
  }

  const handleNewDashboard = async () => {
    if (creating()) return
    setCreating(true)
    setCreateError(null)
    try {
      const created = await createChat(props.projectId)
      setChats((prev) => [created, ...prev])
      setOpenDashboardIds((prev) =>
        prev.includes(created.dashboard_id) ? prev : [...prev, created.dashboard_id],
      )
      navigate(`/projects/${props.projectId}/dashboards/${created.dashboard_id}`)
    } catch (error) {
      setCreateError(() => error)
    } finally {
      setCreating(false)
    }
  }

  const handleTitleUpdated = (chatId: string, title: string) => {
    setChats((prev) => prev.map((c) => (c.id === chatId ? { ...c, title } : c)))
  }

  return (
    <Errored
      fallback={(err, reset) => {
        const error = () => err()
        const isNotFound = () => {
          const current = error()
          return current instanceof ApiRequestError && current.status === 404
        }
        return (
          <Show when={!isNotFound()} fallback={<NotFoundPage />}>
            <section class="d2d-grid border-b border-border" data-testid="project-detail-error">
              <div class="flex flex-col items-start gap-3 !bg-status-err-bg p-4">
                <p class="m-0 text-sm text-status-err">
                  {t('projects.detail.loadError', { reason: translateApiError(t, error()) })}
                </p>
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => {
                    setReloadCount((n) => n + 1)
                    reset()
                  }}
                >
                  {t('projects.retry')}
                </Button>
              </div>
            </section>
          </Show>
        )
      }}
    >
      <Loading
        fallback={
          <section class="d2d-grid border-b border-border p-4" data-testid="project-detail-loading">
            <span class="sr-only">{t('projects.detail.loading')}</span>
            <Skeleton variant="text" lines={3} />
          </section>
        }
      >
        <section
          // An open chat needs a bounded height, so that its messages scroll and not the page.
          class={[
            'd2d-grid flex flex-col border-b border-border',
            activeChatId() ? 'h-[calc(100dvh-3.5rem)]' : 'min-h-0 flex-1',
          ]}
          data-testid="project-detail-page"
        >
          <div
            // A phone has no room for it above an open chat.
            class={['h-24 w-full shrink-0', activeChatId() && 'max-sm:hidden']}
            data-testid="project-detail-gradient"
            data-gradient-seed={project().gradient_seed}
            style={{ 'background-image': seedGradient(project().gradient_seed) }}
            aria-hidden="true"
          />
          <div class="flex shrink-0 flex-wrap items-center justify-between gap-4 px-4 py-5">
            <div class="min-w-0">
              <div class="flex flex-wrap items-center gap-2">
                <h1 class="m-0 text-lg font-bold tracking-tight text-text break-words">
                  {project().name}
                </h1>
                <Show when={project().role !== 'owner' || project().member_count > 1}>
                  <Badge
                    variant={project().role === 'owner' ? 'accent' : 'neutral'}
                    data-testid="project-detail-role"
                  >
                    {roleLabel(t, project().role)}
                  </Badge>
                </Show>
              </div>
              <Show when={project().role !== 'owner'}>
                <p class="m-0 mt-1 text-xs text-text-muted">
                  {t('projects.ownerLabel', {
                    name: project().owner_name?.trim() || t('projects.unnamedOwner'),
                  })}
                </p>
              </Show>
            </div>
            <div class="flex flex-wrap items-center gap-2">
              <Button
                variant="secondary"
                size="sm"
                href="/app"
                leadingIcon={<IconArrowLeft class="size-3.5" aria-hidden="true" />}
              >
                {t('projects.detail.back')}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                href={`/projects/${project().id}/settings`}
                leadingIcon={<IconSettings class="size-3.5" aria-hidden="true" />}
                data-testid="project-detail-settings"
              >
                {t('projects.detail.settings')}
              </Button>
              <Show when={project().role === 'owner'}>
                <Button
                  variant="danger"
                  size="sm"
                  onClick={() => setDeleting(true)}
                  leadingIcon={<IconTrash2 class="size-3.5" aria-hidden="true" />}
                  data-testid="project-detail-delete"
                >
                  {t('projects.delete')}
                </Button>
              </Show>
            </div>
          </div>
          <ProjectRunner project={project()} />

          <ScrollingTabStrip
            tabs={tabs()}
            activeId={activeTabId()}
            onSelect={handleSelectTab}
            ariaLabel={t('projects.detail.tabsLabel')}
            data-testid="project-tabs"
            trailingAction={
              <Show when={canChat()}>
                <Button
                  size="sm"
                  variant="primary"
                  loading={creating()}
                  onClick={() => void handleNewDashboard()}
                  leadingIcon={<IconPlus class="size-3.5" aria-hidden="true" />}
                  data-testid="new-dashboard-button"
                >
                  {t('projects.detail.newDashboard')}
                </Button>
              </Show>
            }
          />

          <Show when={createError()}>
            {(error) => (
              <p
                class="m-0 px-4 pt-3 text-sm text-status-err"
                role="alert"
                data-testid="dashboard-create-error"
              >
                {translateApiError(t, error())}
              </p>
            )}
          </Show>

          <Show
            when={activeChatId()}
            fallback={
              <div class="p-4" data-testid="dashboards-grid">
                <Show when={!canChat()}>
                  <p class="m-0 text-sm text-text-muted" data-testid="dashboards-viewer-notice">
                    {t('projects.detail.viewerNotice')}
                  </p>
                </Show>
                <Show when={chatsError()}>
                  {(error) => (
                    <div
                      class="mb-3 flex flex-col items-start gap-2 rounded-sm border border-status-err bg-status-err-bg p-4"
                      data-testid="dashboards-error"
                    >
                      <p class="m-0 text-sm text-status-err">
                        {t('projects.detail.chatsError', { reason: translateApiError(t, error()) })}
                      </p>
                      <Button
                        size="sm"
                        variant="secondary"
                        onClick={() => setChatsReload((n) => n + 1)}
                        data-testid="dashboards-retry"
                      >
                        {t('projects.retry')}
                      </Button>
                    </div>
                  )}
                </Show>
                <Show when={canChat() && !chatsError()}>
                  <div class="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-3">
                    <For each={chats()}>
                      {(chat) => (
                        <button
                          type="button"
                          class="flex flex-col items-start justify-between gap-3 rounded-sm border border-border bg-surface-elevated p-4 text-left transition-colors hover:border-border-strong hover:bg-surface-hover"
                          onClick={() =>
                            navigate(`/projects/${props.projectId}/dashboards/${chat.dashboard_id}`)
                          }
                          data-testid="dashboard-card"
                        >
                          <div class="flex items-center gap-2 text-sm font-semibold text-text">
                            <IconLayoutDashboard
                              class="size-4 shrink-0 text-accent-fg"
                              aria-hidden="true"
                            />
                            <span class="break-words">{chat.title}</span>
                          </div>
                          <span class="text-xs font-medium text-accent-fg">
                            {t('projects.detail.openDashboard')}
                          </span>
                        </button>
                      )}
                    </For>
                    <button
                      type="button"
                      disabled={creating()}
                      onClick={() => void handleNewDashboard()}
                      class="flex flex-col items-start justify-center gap-2 rounded-sm border border-dashed border-border-strong bg-surface p-4 text-left transition-colors hover:border-accent hover:bg-surface-hover disabled:opacity-60"
                      data-testid="new-dashboard-card"
                    >
                      <div class="flex items-center gap-2 text-sm font-semibold text-accent-fg">
                        <IconPlus class="size-4 shrink-0" aria-hidden="true" />
                        <span>
                          {creating()
                            ? t('projects.detail.creatingDashboard')
                            : t('projects.detail.newDashboard')}
                        </span>
                      </div>
                      <p class="m-0 text-xs text-text-muted">
                        {t('projects.detail.newDashboardDesc')}
                      </p>
                    </button>
                  </div>
                </Show>
              </div>
            }
          >
            {(chatId) => (
              <div class="min-h-96 flex-1">
                <ChatPane
                  projectId={props.projectId}
                  chatId={chatId()}
                  hasRunner={project().runner_id !== null}
                  runnerOnline={runnerOnline()}
                  sourcesCount={sourcesCount()}
                  agent={agent()}
                  onTitleUpdated={handleTitleUpdated}
                />
              </div>
            )}
          </Show>

          <DeleteProjectDialog
            project={deleting() ? project() : null}
            onOpenChange={(open) => {
              if (!open) setDeleting(false)
            }}
            onDeleted={() => {
              setDeleting(false)
              notifyProjectsChanged()
              navigate('/app', { replace: true })
            }}
          />
        </section>
      </Loading>
    </Errored>
  )
}

export default function ProjectDetailPage() {
  const params = useParams<{ projectId: string; dashboardId?: string }>()
  const validProject = () => UUID_RE.test(params.projectId ?? '')
  const validDashboard = () => !params.dashboardId || UUID_RE.test(params.dashboardId)

  return (
    <Show when={validProject() && validDashboard()} fallback={<NotFoundPage />}>
      <ProjectDetailContent projectId={params.projectId} dashboardId={params.dashboardId} />
    </Show>
  )
}
