import { useParams } from '@solidjs/router'
import { createMemo, createSignal, Errored, Loading, Show } from 'solid-js'
import IconArrowLeft from '~icons/lucide/arrow-left'
import IconDatabase from '~icons/lucide/database'
import IconSettings from '~icons/lucide/settings'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { NotFoundPage } from '../../app/NotFoundPage'
import { Button, EmptyState, Skeleton } from '../../components'
import { useI18n } from '../../i18n/context'
import { ProjectRunner } from '../runners/ProjectRunner'
import { getProject } from './api'
import { projectsRevision } from './projectEvents'

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

function ProjectSourcesContent(props: { projectId: string }) {
  const { t } = useI18n()
  const [reloadCount, setReloadCount] = createSignal(0)

  const project = createMemo(async () => {
    reloadCount()
    projectsRevision()
    return getProject(props.projectId)
  })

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
            <section class="d2d-grid border-b border-border" data-testid="project-sources-error">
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
          <section
            class="d2d-grid border-b border-border p-4"
            data-testid="project-sources-loading"
          >
            <span class="sr-only">{t('projects.detail.loading')}</span>
            <Skeleton variant="text" lines={3} />
          </section>
        }
      >
        <section class="d2d-grid border-b border-border" data-testid="project-sources-page">
          <div class="flex flex-wrap items-center justify-between gap-4 px-4 py-5">
            <div class="min-w-0">
              <h1 class="m-0 text-lg font-bold tracking-tight text-text">
                {t('projects.sources.title')}
              </h1>
              <p class="m-0 mt-1 text-sm text-text-muted break-words">
                {t('projects.sources.subtitle', { name: project().name })}
              </p>
            </div>
            <div class="flex flex-wrap items-center gap-2">
              <Button
                variant="secondary"
                size="sm"
                href={`/projects/${project().id}`}
                leadingIcon={<IconArrowLeft class="size-3.5" aria-hidden="true" />}
              >
                {t('settings.backToProject')}
              </Button>
              <Button
                variant="secondary"
                size="sm"
                href={`/projects/${project().id}/settings`}
                leadingIcon={<IconSettings class="size-3.5" aria-hidden="true" />}
              >
                {t('projects.sources.projectSettings')}
              </Button>
            </div>
          </div>
          <ProjectRunner project={project()} />
          <div class="p-4">
            <EmptyState
              icon={<IconDatabase class="size-4" aria-hidden="true" />}
              title={t('projects.sources.emptyTitle')}
              description={t('projects.sources.emptyDescription')}
            />
          </div>
        </section>
      </Loading>
    </Errored>
  )
}

export default function ProjectSourcesPage() {
  const params = useParams<{ projectId: string }>()
  const validUuid = () => UUID_RE.test(params.projectId ?? '')

  return (
    <Show when={validUuid()} fallback={<NotFoundPage />}>
      <ProjectSourcesContent projectId={params.projectId} />
    </Show>
  )
}
