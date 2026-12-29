import { useNavigate, useParams } from '@solidjs/router'
import { createMemo, createSignal, Errored, Loading, Show } from 'solid-js'
import IconArrowLeft from '~icons/lucide/arrow-left'
import IconSettings from '~icons/lucide/settings'
import IconTrash2 from '~icons/lucide/trash-2'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { NotFoundPage } from '../../app/NotFoundPage'
import { Badge, Button, Skeleton } from '../../components'
import { seedGradient } from '../../design/seedGradient'
import { useI18n } from '../../i18n/context'
import { ProjectRunner } from '../runners/ProjectRunner'
import { getProject, type ProjectRole } from './api'
import { DeleteProjectDialog } from './DeleteProjectDialog'
import { notifyProjectsChanged, projectsRevision } from './projectEvents'

const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i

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

function ProjectDetailContent(props: { projectId: string }) {
  const { t } = useI18n()
  const navigate = useNavigate()
  const [reloadCount, setReloadCount] = createSignal(0)
  const [deleting, setDeleting] = createSignal(false)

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
        <section class="d2d-grid border-b border-border" data-testid="project-detail-page">
          <div
            class="h-24 w-full"
            data-testid="project-detail-gradient"
            data-gradient-seed={project().gradient_seed}
            style={{ 'background-image': seedGradient(project().gradient_seed) }}
            aria-hidden="true"
          />
          <div class="flex flex-wrap items-center justify-between gap-4 px-4 py-5">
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
          <div class="p-4">
            <h2 class="m-0 text-sm font-semibold text-text">{t('projects.detail.sourcesTitle')}</h2>
            <p class="m-0 mt-1 text-sm text-text-muted">{t('projects.detail.sourcesBody')}</p>
          </div>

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
  const params = useParams<{ projectId: string }>()
  const validUuid = () => UUID_RE.test(params.projectId ?? '')

  return (
    <Show when={validUuid()} fallback={<NotFoundPage />}>
      <ProjectDetailContent projectId={params.projectId} />
    </Show>
  )
}
