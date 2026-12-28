import { createSignal, For, onCleanup, onSettled, Show } from 'solid-js'
import { translateApiError } from '../../api/errors'
import { Badge, Button, Skeleton, showToast } from '../../components'
import { useI18n } from '../../i18n/context'
import { fetchSessions, revokeOtherSessions, revokeSession, type SessionInfo } from '../auth/api'
import { AuthAlert } from '../auth/components/AuthAlert'

export function SessionsSection() {
  const { t, locale } = useI18n()
  const [sessions, setSessions] = createSignal<SessionInfo[]>([])
  const [loading, setLoading] = createSignal(true)
  const [error, setError] = createSignal<string | undefined>()
  const [revokingId, setRevokingId] = createSignal<string | null>(null)
  const [revokingOthers, setRevokingOthers] = createSignal(false)

  const load = async (signal?: AbortSignal) => {
    setError(undefined)
    try {
      const rows = await fetchSessions(signal)
      setSessions(rows)
    } catch (err) {
      if ((err as Error).name !== 'AbortError') {
        setError(translateApiError(t, err))
      }
    } finally {
      setLoading(false)
    }
  }

  const controller = new AbortController()
  onCleanup(() => controller.abort())
  onSettled(() => {
    void load(controller.signal)
  })

  const formatDate = (iso: string) =>
    new Intl.DateTimeFormat(locale(), { dateStyle: 'medium', timeStyle: 'short' }).format(
      new Date(iso),
    )

  const handleRevoke = async (id: string) => {
    if (revokingId() !== null) return
    setRevokingId(id)
    setError(undefined)
    try {
      await revokeSession(id)
      setSessions((prev) => prev.filter((session) => session.id !== id))
      showToast({ title: t('settings.personal.revokedToast'), variant: 'ok' })
    } catch (err) {
      setError(translateApiError(t, err))
    } finally {
      setRevokingId(null)
    }
  }

  const handleRevokeOthers = async () => {
    if (revokingOthers()) return
    setRevokingOthers(true)
    setError(undefined)
    try {
      await revokeOtherSessions()
      setSessions((prev) => prev.filter((session) => session.current))
      showToast({ title: t('settings.personal.revokedOthersToast'), variant: 'ok' })
    } catch (err) {
      setError(translateApiError(t, err))
    } finally {
      setRevokingOthers(false)
    }
  }

  const hasOtherSessions = () => sessions().some((session) => !session.current)

  return (
    <div class="p-4" data-testid="settings-sessions">
      <div class="flex flex-wrap items-start justify-between gap-3">
        <div class="min-w-0 max-w-lg">
          <h3 class="m-0 text-base font-semibold text-text">
            {t('settings.personal.sessionsTitle')}
          </h3>
          <p class="m-0 mt-1 text-sm text-text-muted">
            {t('settings.personal.sessionsDescription')}
          </p>
        </div>
        <Show when={hasOtherSessions()}>
          <Button
            variant="secondary"
            size="sm"
            loading={revokingOthers()}
            onClick={() => void handleRevokeOthers()}
            data-testid="revoke-other-sessions"
          >
            {t('settings.personal.revokeOtherSessions')}
          </Button>
        </Show>
      </div>

      <Show when={error()}>
        {(message) => (
          <div class="mt-4 max-w-lg">
            <AuthAlert variant="err" message={message()} />
          </div>
        )}
      </Show>

      <Show
        when={!loading()}
        fallback={
          <div class="mt-4 max-w-lg">
            <Skeleton variant="text" lines={2} />
          </div>
        }
      >
        <div class="mt-4 max-w-lg divide-y divide-border rounded-sm border border-border">
          <For each={sessions()} keyed={(item) => item.id}>
            {(item) => (
              <div
                class="flex flex-wrap items-center justify-between gap-3 px-3 py-2.5"
                data-testid="session-row"
                data-current={item().current ? 'true' : 'false'}
              >
                <div class="min-w-0 flex-1">
                  <div class="flex flex-wrap items-center gap-2">
                    <span class="truncate text-sm font-medium text-text">
                      {item().user_agent.trim() || t('settings.personal.unknownDevice')}
                    </span>
                    <Show when={item().current}>
                      <Badge variant="accent">{t('settings.personal.currentSession')}</Badge>
                    </Show>
                  </div>
                  <div class="mt-0.5 flex flex-wrap gap-x-3 text-xs text-text-muted">
                    <span>
                      {t('settings.personal.lastActive', {
                        date: formatDate(item().last_used_at),
                      })}
                    </span>
                    <span>
                      {t('settings.personal.createdAt', {
                        date: formatDate(item().created_at),
                      })}
                    </span>
                  </div>
                </div>
                <Show when={!item().current}>
                  <Button
                    variant="secondary"
                    size="sm"
                    loading={revokingId() === item().id}
                    disabled={revokingId() !== null || revokingOthers()}
                    onClick={() => void handleRevoke(item().id)}
                    data-testid={`revoke-session-${item().id}`}
                  >
                    {t('settings.personal.revokeSession')}
                  </Button>
                </Show>
              </div>
            )}
          </For>
        </div>
      </Show>
    </div>
  )
}
