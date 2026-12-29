import { createEffect, createMemo, createSignal, Errored, For, Loading, Show } from 'solid-js'
import IconFolder from '~icons/lucide/folder'
import IconPlus from '~icons/lucide/plus'
import IconSettings from '~icons/lucide/settings'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { Button, EmptyState, Skeleton } from '../../components'
import { useI18n } from '../../i18n/context'
import { useAuth } from '../auth/context'
import { createRunnerList } from '../runners/runnerList'
import { listProjects, type Project } from './api'
import { CreateProjectDialog } from './CreateProjectDialog'
import { DeleteProjectDialog } from './DeleteProjectDialog'
import { ProjectCard } from './ProjectCard'
import { notifyProjectsChanged, projectsRevision } from './projectEvents'

export default function ProjectsPage() {
  const { t } = useI18n()
  const auth = useAuth()
  const runners = createRunnerList(() => Boolean(auth.user()))
  const [reloadCount, setReloadCount] = createSignal(0)
  const [added, setAdded] = createSignal<Project[]>([])
  const [removedIds, setRemovedIds] = createSignal<ReadonlySet<string>>(new Set())
  const [createOpen, setCreateOpen] = createSignal(false)
  const [deleteTarget, setDeleteTarget] = createSignal<Project | null>(null)

  createEffect(
    () => projectsRevision(),
    () => {
      setAdded([])
      setRemovedIds(new Set<string>())
    },
  )

  const fetchedProjects = createMemo(async () => {
    reloadCount()
    projectsRevision()
    return listProjects()
  })

  const projects = createMemo(() => {
    const removed = removedIds()
    const base = fetchedProjects()
    const seen = new Set(base.map((project) => project.id))
    const merged = [...added().filter((project) => !seen.has(project.id)), ...base]
    return merged.filter((project) => !removed.has(project.id))
  })

  const retry = () => {
    setAdded([])
    setRemovedIds(new Set<string>())
    setReloadCount((n) => n + 1)
  }

  return (
    <section class="d2d-grid border-b border-border" data-testid="projects-page">
      <div class="flex flex-wrap items-center justify-between gap-4 px-4 py-5">
        <div class="min-w-0">
          <h1 class="m-0 text-lg font-bold tracking-tight text-text">{t('projects.title')}</h1>
          <p class="m-0 mt-1 text-sm text-text-muted">{t('projects.subtitle')}</p>
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <Button
            variant="secondary"
            size="sm"
            href="/settings"
            leadingIcon={<IconSettings class="size-3.5" aria-hidden="true" />}
            data-testid="projects-settings-button"
          >
            {t('projects.settings')}
          </Button>
          <Button
            variant="primary"
            size="sm"
            onClick={() => setCreateOpen(true)}
            leadingIcon={<IconPlus class="size-3.5" aria-hidden="true" />}
            data-testid="projects-create-button"
          >
            {t('projects.newProject')}
          </Button>
        </div>
      </div>

      <Errored
        fallback={(err, reset) => {
          const error = () => err()
          const isUnauthorized = () => {
            const current = error()
            return current instanceof ApiRequestError && current.status === 401
          }
          return (
            <Show
              when={!isUnauthorized()}
              fallback={
                <div class="p-4" data-testid="projects-login-prompt">
                  <EmptyState
                    icon={<IconFolder class="size-4" aria-hidden="true" />}
                    title={t('projects.loginRequiredTitle')}
                    description={t('auth.account.guestPrompt')}
                    action={
                      <Button variant="primary" size="sm" href="/login">
                        {t('projects.loginAction')}
                      </Button>
                    }
                    secondaryAction={
                      <Button variant="secondary" size="sm" href="/register">
                        {t('auth.actions.register')}
                      </Button>
                    }
                  />
                </div>
              }
            >
              <div
                class="flex flex-col items-start gap-3 !bg-status-err-bg p-4"
                data-testid="projects-error"
              >
                <p class="m-0 text-sm text-status-err">
                  {t('projects.loadError', { reason: translateApiError(t, error()) })}
                </p>
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => {
                    retry()
                    reset()
                  }}
                >
                  {t('projects.retry')}
                </Button>
              </div>
            </Show>
          )
        }}
      >
        <Loading
          fallback={
            <div class="d2d-grid sm:grid-cols-2 lg:grid-cols-3" data-testid="projects-loading">
              <span class="sr-only">{t('projects.loading')}</span>
              <div class="p-4">
                <Skeleton variant="card" />
              </div>
              <div class="p-4">
                <Skeleton variant="card" />
              </div>
              <div class="p-4">
                <Skeleton variant="card" />
              </div>
            </div>
          }
        >
          <Show
            when={projects().length > 0}
            fallback={
              <div class="p-4" data-testid="projects-empty-cell">
                <EmptyState
                  data-testid="projects-empty"
                  icon={<IconFolder class="size-4" aria-hidden="true" />}
                  title={t('projects.emptyTitle')}
                  description={t('projects.emptyDescription')}
                  action={
                    <Button
                      variant="primary"
                      size="sm"
                      onClick={() => setCreateOpen(true)}
                      leadingIcon={<IconPlus class="size-3.5" aria-hidden="true" />}
                      data-testid="projects-empty-create-button"
                    >
                      {t('projects.newProject')}
                    </Button>
                  }
                />
              </div>
            }
          >
            <div class="d2d-grid sm:grid-cols-2 lg:grid-cols-3" data-testid="projects-grid">
              <For each={projects()} keyed={(project) => project.id}>
                {(project) => (
                  <ProjectCard
                    project={project()}
                    runnerName={
                      runners.runners()?.find((item) => item.id === project().runner_id)?.name
                    }
                    onRequestDelete={setDeleteTarget}
                  />
                )}
              </For>
            </div>
          </Show>
        </Loading>
      </Errored>

      <CreateProjectDialog
        open={createOpen()}
        onOpenChange={setCreateOpen}
        onCreated={(created) => {
          setAdded((prev) => [created, ...prev])
          notifyProjectsChanged()
        }}
      />

      <DeleteProjectDialog
        project={deleteTarget()}
        onOpenChange={(open) => {
          if (!open) setDeleteTarget(null)
        }}
        onDeleted={(projectId) => {
          setAdded((prev) => prev.filter((item) => item.id !== projectId))
          setRemovedIds((prev) => new Set(prev).add(projectId))
          notifyProjectsChanged()
        }}
      />
    </section>
  )
}
