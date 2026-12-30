import { useParams, useSearchParams } from '@solidjs/router'
import { createMemo, createSignal, Errored, Loading, Show, untrack } from 'solid-js'
import IconArrowLeft from '~icons/lucide/arrow-left'
import IconLock from '~icons/lucide/lock'
import { Button } from '../../components'
import { useI18n } from '../../i18n/context'
import type { Project } from '../projects/api'
import { ProjectRunner } from '../runners/ProjectRunner'
import { createRunnerList } from '../runners/runnerList'
import { type Connector, listConnectors, listSources } from './api'
import { ConnectorGrid } from './ConnectorGrid'
import { ConnectFlow } from './connect/ConnectFlow'
import { connectorText } from './connectorText'
import { FileFlow } from './files/FileFlow'
import { LoadError, PageLoading } from './LoadState'
import { ProjectFrame } from './ProjectFrame'
import { RunnerNotice } from './RunnerNotice'
import { SourcesTabs } from './SourcesTabs'

function AddSource(props: { project: Project }) {
  const { t } = useI18n()
  const [query] = useSearchParams<{ kind?: string; source?: string }>()
  const projectId = untrack(() => props.project.id)
  const runners = createRunnerList()
  const runner = () => runners.runners()?.find((item) => item.id === props.project.runner_id)
  const [reads, setReads] = createSignal(0)
  const connectors = createMemo(async () => {
    reads()
    return listConnectors(projectId)
  })
  // Only to propose a free name. The server refuses a taken one.
  const [takenNames, setTakenNames] = createSignal<string[]>([])
  void listSources(projectId).then(
    (sources) => setTakenNames(sources.map((source) => source.name)),
    () => undefined,
  )
  const chosen = () => connectors().find((connector) => connector.kind === query.kind)
  const title = () => {
    const connector = query.kind ? chosen() : undefined
    if (!connector) return t('sources.add')
    return t('sources.addKind', {
      kind: connectorText(t, connector.display_name_key) ?? connector.kind,
    })
  }

  const header = (heading: string) => (
    <div class="flex flex-wrap items-center justify-between gap-4 px-4 py-5">
      <h1 class="m-0 text-lg font-bold tracking-tight text-text">{heading}</h1>
      <div class="flex flex-wrap items-center gap-2">
        <Show when={query.kind}>
          <Button
            variant="secondary"
            size="sm"
            href={`/projects/${projectId}/sources/new`}
            rel={chosen()?.oauth?.picker ? 'external' : undefined}
          >
            {t('sources.picker.other')}
          </Button>
        </Show>
        <Button
          variant="secondary"
          size="sm"
          href={`/projects/${projectId}/sources`}
          leadingIcon={<IconArrowLeft class="size-3.5" aria-hidden="true" />}
        >
          {t('sources.backToSources')}
        </Button>
      </div>
    </div>
  )

  return (
    <Errored
      fallback={(error, reset) => (
        <>
          {header(t('sources.add'))}
          <RunnerNotice runner={runner()} />
          <div class="p-4">
            <LoadError
              error={error()}
              onRetry={() => {
                setReads((n) => n + 1)
                reset()
              }}
            />
          </div>
        </>
      )}
    >
      <Loading
        fallback={
          <>
            {header(t('sources.add'))}
            <PageLoading />
          </>
        }
      >
        {header(title())}
        <div class="flex min-w-0 flex-col gap-4 p-4">
          <p class="m-0 flex items-start gap-2 text-sm text-text" data-testid="passwords-stay">
            <IconLock class="mt-0.5 size-4 shrink-0 text-text-muted" aria-hidden="true" />
            <span>{t('sources.passwords')}</span>
          </p>
          <RunnerNotice runner={runner()} />
          <Show
            when={query.kind ? chosen() : undefined}
            keyed
            fallback={
              <ConnectorGrid
                connectors={connectors()}
                href={`/projects/${projectId}/sources/new`}
              />
            }
          >
            {(connector: Connector) => (
              <Show
                when={connector.file_input?.tables}
                fallback={
                  <ConnectFlow
                    projectId={projectId}
                    connector={connector}
                    runner={runner()}
                    takenNames={takenNames()}
                    reconnectSourceId={query.source}
                  />
                }
              >
                <FileFlow projectId={projectId} connector={connector} takenNames={takenNames()} />
              </Show>
            )}
          </Show>
        </div>
      </Loading>
    </Errored>
  )
}

export default function AddSourcePage() {
  const { t } = useI18n()
  const params = useParams<{ projectId: string }>()

  return (
    <ProjectFrame projectId={params.projectId} data-testid="add-source-page">
      {(project) => (
        <Show
          when={project().role === 'owner'}
          fallback={
            <div class="flex flex-col items-start gap-3 p-4" data-testid="add-source-forbidden">
              <p class="m-0 text-sm text-text">{t('errors.forbidden')}</p>
              <Button variant="secondary" size="sm" href={`/projects/${project().id}`}>
                {t('settings.backToProject')}
              </Button>
            </div>
          }
        >
          <SourcesTabs projectId={project().id} current="new" canAdd />
          <Show
            when={project().runner_id !== null}
            fallback={
              <div>
                <ProjectRunner project={project()} />
              </div>
            }
          >
            <AddSource project={project()} />
          </Show>
        </Show>
      )}
    </ProjectFrame>
  )
}
