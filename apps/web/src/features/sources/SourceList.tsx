import { createEffect, createSignal, For, onSettled, Show, untrack } from 'solid-js'
import IconDatabase from '~icons/lucide/database'
import { translateApiError } from '../../api/errors'
import { useLiveSocket } from '../../api/wsContext'
import { Badge, Button, EmptyState } from '../../components'
import { useI18n } from '../../i18n/context'
import { listSources, refreshSource, type Source } from './api'
import { LoadError, PageLoading } from './LoadState'
import { Warnings } from './Warnings'

/** The sources of a project with their state. The tree with the tables is a later screen. */
export function SourceList(props: { projectId: string; canManage: boolean }) {
  const { t } = useI18n()
  const socket = useLiveSocket()
  const [sources, setSources] = createSignal<Source[]>()
  const [error, setError] = createSignal<unknown>()
  const [refreshError, setRefreshError] = createSignal<string>()

  const read = async () => {
    try {
      const found = await listSources(untrack(() => props.projectId))
      setSources(found)
      setError(undefined)
    } catch (failure) {
      setError(() => failure)
    }
  }

  createEffect(
    () => socket.state() === 'connected',
    () => void read(),
  )
  onSettled(() =>
    socket.subscribe((message) => {
      if (message.type === 'source_discovery' && message.project_id === props.projectId) {
        void read()
      }
    }),
  )

  const refresh = async (source: Source) => {
    setRefreshError(undefined)
    try {
      await refreshSource(props.projectId, source.id)
      await read()
    } catch (failure) {
      setRefreshError(translateApiError(t, failure))
    }
  }

  const status = (source: Source) => {
    switch (source.discovery_status) {
      case 'succeeded':
        return { variant: 'ok' as const, text: t('sources.list.ready') }
      case 'failed':
        return { variant: 'err' as const, text: t('sources.list.failed') }
      default:
        return { variant: 'info' as const, text: t('sources.list.reading') }
    }
  }

  return (
    <div class="flex min-w-0 flex-col gap-3 p-4">
      <Show when={error()}>
        <LoadError error={error()} onRetry={() => void read()} />
      </Show>
      <Show when={refreshError()}>
        <p role="alert" class="m-0 text-sm text-status-err">
          {refreshError()}
        </p>
      </Show>
      <Show when={sources()} fallback={error() ? null : <PageLoading />}>
        {(found) => (
          <Show
            when={found().length > 0}
            fallback={
              <EmptyState
                icon={<IconDatabase class="size-4" aria-hidden="true" />}
                title={t('sources.list.emptyTitle')}
                description={
                  props.canManage ? t('sources.list.emptyOwner') : t('sources.list.emptyMember')
                }
              />
            }
          >
            <ul class="m-0 flex list-none flex-col gap-3 p-0">
              <For each={found()}>
                {(source) => (
                  <li
                    class="flex min-w-0 flex-col gap-2 rounded-sm border border-border p-3"
                    data-testid="source-item"
                  >
                    <div class="flex flex-wrap items-center gap-2">
                      <h2 class="m-0 min-w-0 text-sm font-semibold break-all text-text">
                        {source.name}
                      </h2>
                      <Badge variant={status(source).variant}>{status(source).text}</Badge>
                      <Show when={props.canManage && source.discovery_status === 'failed'}>
                        <Button variant="secondary" size="sm" onClick={() => void refresh(source)}>
                          {t('sources.list.readAgain')}
                        </Button>
                      </Show>
                    </div>
                    <Warnings warnings={source.warnings} />
                  </li>
                )}
              </For>
            </ul>
          </Show>
        )}
      </Show>
    </div>
  )
}
