import { useParams } from '@solidjs/router'
import { Show } from 'solid-js'
import IconArrowLeft from '~icons/lucide/arrow-left'
import IconPlus from '~icons/lucide/plus'
import IconSettings from '~icons/lucide/settings'
import { Button } from '../../components'
import { useI18n } from '../../i18n/context'
import { ProjectRunner } from '../runners/ProjectRunner'
import { ProjectFrame } from './ProjectFrame'
import { SourceList } from './SourceList'

export default function SourcesPage() {
  const { t } = useI18n()
  const params = useParams<{ projectId: string }>()

  return (
    <ProjectFrame projectId={params.projectId} data-testid="project-sources-page">
      {(project) => (
        <>
          <div class="flex flex-wrap items-center justify-between gap-4 px-4 py-5">
            <div class="min-w-0">
              <h1 class="m-0 text-lg font-bold tracking-tight text-text">{t('sources.title')}</h1>
              <p class="m-0 mt-1 text-sm break-words text-text-muted">
                {t('sources.subtitle', { name: project().name })}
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
                {t('sources.projectSettings')}
              </Button>
              <Show when={project().role === 'owner'}>
                <Button
                  variant="primary"
                  size="sm"
                  href={`/projects/${project().id}/sources/new`}
                  leadingIcon={<IconPlus class="size-3.5" aria-hidden="true" />}
                  data-testid="add-source"
                >
                  {t('sources.add')}
                </Button>
              </Show>
            </div>
          </div>
          <ProjectRunner project={project()} />
          {/* Viewers may not list the sources at all. */}
          <Show
            when={project().role !== 'viewer'}
            fallback={
              <p class="m-0 p-4 text-sm text-text" data-testid="sources-not-allowed">
                {t('sources.list.notAllowed')}
              </p>
            }
          >
            <SourceList projectId={project().id} canManage={project().role === 'owner'} />
          </Show>
        </>
      )}
    </ProjectFrame>
  )
}
