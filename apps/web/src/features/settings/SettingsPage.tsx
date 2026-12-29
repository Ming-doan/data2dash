import { useParams, useSearchParams } from '@solidjs/router'
import { createEffect, createMemo, createSignal, Errored, Loading, Show } from 'solid-js'
import IconArrowLeft from '~icons/lucide/arrow-left'
import IconSettings from '~icons/lucide/settings'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { NotFoundPage } from '../../app/NotFoundPage'
import { Button, EmptyState, Skeleton, type TabItem, Tabs } from '../../components'
import { useI18n } from '../../i18n/context'
import { useAuth } from '../auth/context'
import { getProject, type Project } from '../projects/api'
import { projectsRevision } from '../projects/projectEvents'
import { PersonalSettingsTab } from './PersonalSettingsTab'
import { ProjectSettingsTab } from './ProjectSettingsTab'
import { RunnerSettingsTab } from './RunnerSettingsTab'

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

function SettingsShell(props: {
  project?: Project | undefined
  onProjectUpdated?: (p: Project) => void
}) {
  const { t } = useI18n()
  const auth = useAuth()
  const [searchParams, setSearchParams] = useSearchParams<{ tab?: string; error?: string }>()

  const insideProject = () => props.project !== undefined

  const validTab = (tab: string | undefined): string => {
    if (tab === 'project' && insideProject()) return 'project'
    if (tab === 'runner') return 'runner'
    if (tab === 'personal') return 'personal'
    return insideProject() ? 'project' : 'personal'
  }

  const [selectedTab, setSelectedTab] = createSignal<string | undefined>(undefined)
  const activeTab = createMemo(() => validTab(selectedTab() ?? searchParams.tab))

  const oauthError = createMemo(() => {
    const code = searchParams.error?.trim()
    if (!code) return undefined
    return translateApiError(
      t,
      new ApiRequestError(400, { code, message_key: `errors.${code}`, details: null }),
    )
  })

  const nextPath = createMemo(() =>
    props.project
      ? `/projects/${props.project.id}/settings?tab=personal`
      : '/settings?tab=personal',
  )

  const tabItems = createMemo((): TabItem[] => {
    const items: TabItem[] = []
    if (props.project) {
      const currentProject = props.project
      items.push({
        value: 'project',
        label: t('settings.tabs.project'),
        content: () => (
          <Show when={auth.user()}>
            {(account) => (
              <ProjectSettingsTab
                project={props.project ?? currentProject}
                currentUserId={account().id}
                onProjectUpdated={(updated) => props.onProjectUpdated?.(updated)}
              />
            )}
          </Show>
        ),
      })
    }
    items.push({
      value: 'runner',
      label: t('settings.tabs.runner'),
      content: () => <RunnerSettingsTab />,
    })
    items.push({
      value: 'personal',
      label: t('settings.tabs.personal'),
      content: () => (
        <Show when={auth.user()}>
          {(account) => (
            <PersonalSettingsTab
              account={account()}
              nextPath={nextPath()}
              oauthError={oauthError()}
            />
          )}
        </Show>
      ),
    })
    return items
  })

  return (
    <section class="d2d-grid border-b border-border" data-testid="settings-page">
      <div class="flex flex-wrap items-center justify-between gap-4 px-4 py-5">
        <div class="min-w-0">
          <h1 class="m-0 text-lg font-bold tracking-tight text-text">{t('settings.title')}</h1>
          <p class="m-0 mt-1 text-sm text-text-muted break-words">
            {props.project
              ? t('settings.subtitleProject', { name: props.project.name })
              : t('settings.subtitle')}
          </p>
        </div>
        <Button
          variant="secondary"
          size="sm"
          href={props.project ? `/projects/${props.project.id}` : '/app'}
          leadingIcon={<IconArrowLeft class="size-3.5" aria-hidden="true" />}
          data-testid="settings-back"
        >
          {props.project ? t('settings.backToProject') : t('settings.backToApp')}
        </Button>
      </div>

      <Show
        when={auth.checked()}
        fallback={
          <div class="p-4">
            <Skeleton variant="text" lines={4} />
          </div>
        }
      >
        <Show
          when={auth.user()}
          fallback={
            <div class="p-4" data-testid="settings-login-prompt">
              <EmptyState
                icon={<IconSettings class="size-4" aria-hidden="true" />}
                title={t('settings.loginRequiredTitle')}
                description={t('auth.account.guestPrompt')}
                action={
                  <Button variant="primary" size="sm" href="/login">
                    {t('auth.actions.logIn')}
                  </Button>
                }
              />
            </div>
          }
        >
          <div class="p-0">
            <Tabs
              items={tabItems()}
              value={activeTab()}
              onChange={(next) => {
                setSelectedTab(next)
                setSearchParams({ tab: next, error: undefined }, { replace: true })
              }}
              data-testid="settings-tabs"
            />
          </div>
        </Show>
      </Show>
    </section>
  )
}

function ProjectSettingsContent(props: { projectId: string }) {
  const { t } = useI18n()
  const [reloadCount, setReloadCount] = createSignal(0)
  const [override, setOverride] = createSignal<{ id: string; project: Project } | null>(null)

  createEffect(
    () => projectsRevision(),
    () => {
      setOverride(null)
    },
  )

  const fetched = createMemo(async () => {
    reloadCount()
    projectsRevision()
    return getProject(props.projectId)
  })

  const project = () => {
    const base = fetched()
    const currentOverride = override()
    return currentOverride && currentOverride.id === base.id ? currentOverride.project : base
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
            <section class="d2d-grid border-b border-border" data-testid="settings-project-error">
              <div class="flex flex-col items-start gap-3 !bg-status-err-bg p-4">
                <p class="m-0 text-sm text-status-err">
                  {t('projects.detail.loadError', { reason: translateApiError(t, error()) })}
                </p>
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => {
                    setOverride(null)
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
          <section class="d2d-grid border-b border-border p-4" data-testid="settings-loading">
            <span class="sr-only">{t('projects.detail.loading')}</span>
            <Skeleton variant="text" lines={4} />
          </section>
        }
      >
        <Show when={project()}>
          {(resolved) => (
            <SettingsShell
              project={resolved()}
              onProjectUpdated={(updated) => setOverride({ id: updated.id, project: updated })}
            />
          )}
        </Show>
      </Loading>
    </Errored>
  )
}

export default function SettingsPage() {
  const params = useParams<{ projectId?: string }>()

  return (
    <Show when={params.projectId !== undefined} fallback={<SettingsShell />}>
      <Show when={UUID_RE.test(params.projectId ?? '')} fallback={<NotFoundPage />}>
        <ProjectSettingsContent projectId={params.projectId as string} />
      </Show>
    </Show>
  )
}
