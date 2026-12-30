import { createEffect, createSignal, For, onCleanup, onSettled, Show, untrack } from 'solid-js'
import IconDatabase from '~icons/lucide/database'
import { translateApiError } from '../../api/errors'
import { useLiveSocket } from '../../api/wsContext'
import { Badge, Button, EmptyState } from '../../components'
import { useI18n } from '../../i18n/context'
import { listSources, refreshSource, type Source, startSourceOAuth, updateSource } from './api'
import { LoadError, PageLoading } from './LoadState'
import {
  consumeStoredOAuthResult,
  openOAuthWindow,
  type SourceOAuthResult,
} from './oauth/sourceOAuth'
import { Warnings } from './Warnings'

/** The sources of a project with their state. */
export function SourceList(props: { projectId: string; canManage: boolean }) {
  const { t } = useI18n()
  const socket = useLiveSocket()
  const [sources, setSources] = createSignal<Source[]>()
  const [error, setError] = createSignal<unknown>()
  const [refreshError, setRefreshError] = createSignal<string>()
  const [reconnectingId, setReconnectingId] = createSignal<string>()
  let cancelOAuth: (() => void) | undefined

  onCleanup(() => cancelOAuth?.())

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

  const finishReconnect = async (result: SourceOAuthResult) => {
    setReconnectingId(undefined)
    if (result.error) {
      setRefreshError(
        translateApiError(t, { code: result.error, message_key: `errors.${result.error}` }),
      )
      return
    }
    if (!result.sealedSecret || !result.sourceId) {
      setRefreshError(t('errors.oauth_failed'))
      return
    }
    try {
      await updateSource(props.projectId, result.sourceId, { sealed_secret: result.sealedSecret })
      await refreshSource(props.projectId, result.sourceId)
      await read()
    } catch (failure) {
      setRefreshError(translateApiError(t, failure))
    }
  }

  const stored = consumeStoredOAuthResult(props.projectId, 'google_sheets')
  if (stored?.sourceId) {
    void finishReconnect(stored)
  }

  const reconnect = async (source: Source) => {
    setRefreshError(undefined)
    setReconnectingId(source.id)
    try {
      const { url } = await startSourceOAuth(props.projectId, 'google', {
        kind: source.kind,
        source_id: source.id,
        picker: false,
        next: `${window.location.pathname}${window.location.search}`,
      })
      cancelOAuth?.()
      cancelOAuth = openOAuthWindow(
        url,
        (res) => void finishReconnect(res),
        () => {
          setReconnectingId(undefined)
        },
      )
    } catch (failure) {
      setReconnectingId(undefined)
      setRefreshError(translateApiError(t, failure))
    }
  }

  const needsReconnect = (source: Source) =>
    source.discovery_status === 'failed' &&
    (source.discovery_error_code === 'source_auth_failed' ||
      source.discovery_error_code === 'source_permission_denied' ||
      source.discovery_error_code === 'source_secret_required')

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
                      <Show when={props.canManage && source.kind === 'google_sheets'}>
                        <Button
                          variant={needsReconnect(source) ? 'primary' : 'secondary'}
                          size="sm"
                          loading={reconnectingId() === source.id}
                          onClick={() => void reconnect(source)}
                          data-testid="reconnect-source"
                        >
                          {t('sources.oauth.reconnect')}
                        </Button>
                        <Show when={needsReconnect(source)}>
                          <Button
                            variant="secondary"
                            size="sm"
                            href={`/projects/${props.projectId}/sources/new?kind=${encodeURIComponent(source.kind)}&source=${encodeURIComponent(source.id)}`}
                            rel="external"
                            data-testid="repick-sheet"
                          >
                            {t('sources.oauth.chooseSheet')}
                          </Button>
                        </Show>
                      </Show>
                    </div>
                    <Show when={needsReconnect(source)}>
                      <p class="m-0 text-xs text-status-err" data-testid="source-auth-error">
                        {translateApiError(t, {
                          code: source.discovery_error_code ?? 'source_auth_failed',
                          message_key: `errors.${source.discovery_error_code ?? 'source_auth_failed'}`,
                        })}
                      </p>
                    </Show>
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
