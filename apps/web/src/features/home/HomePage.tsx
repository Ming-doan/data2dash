import { useInRouter, useNavigate } from '@solidjs/router'
import { createMemo, createSignal, Errored, Loading, onSettled, Show } from 'solid-js'
import { fetchServerAbout } from '../../api/client'
import { translateApiError } from '../../api/errors'
import { useLiveSocket } from '../../api/wsContext'
import { translateSocketState } from '../../api/wsLabel'
import { Button, Skeleton } from '../../components'
import { useI18n } from '../../i18n/context'
import { useTheme } from '../../theme/context'
import { useOptionalAuth } from '../auth/context'

function ServerStatusCard() {
  const { t } = useI18n()
  const { resolvedTheme } = useTheme()
  const liveSocket = useLiveSocket()
  const [reloadCount, setReloadCount] = createSignal(0)

  const about = createMemo(async () => {
    reloadCount()
    return fetchServerAbout()
  })

  const themeLabel = () =>
    resolvedTheme() === 'dark' ? t('shell.theme.dark') : t('shell.theme.light')

  return (
    <Errored
      fallback={(err, reset) => (
        <div
          class="flex flex-col items-start gap-3 !bg-status-err-bg p-4"
          data-testid="server-status-error"
        >
          <p class="m-0 text-sm text-status-err">
            {t('home.serverUnavailable', { reason: translateApiError(t, err()) })}
          </p>
          <Button
            variant="secondary"
            size="sm"
            onClick={() => {
              setReloadCount((n) => n + 1)
              reset()
            }}
          >
            {t('home.retry')}
          </Button>
        </div>
      )}
    >
      <Loading
        fallback={
          <div class="p-4">
            <span class="sr-only">{t('home.loading')}</span>
            <Skeleton variant="text" lines={2} />
          </div>
        }
      >
        <div class="d2d-grid sm:grid-cols-2 lg:grid-cols-4" data-testid="server-status">
          <Fact label={t('home.serverLabel')} value={about().name} />
          <Fact label={t('home.versionLabel')} value={about().version} />
          <Fact label={t('home.liveLabel')} value={translateSocketState(t, liveSocket.state())} />
          <Fact label={t('home.themeLabel')} value={themeLabel()} />
        </div>
      </Loading>
    </Errored>
  )
}

function Fact(props: { label: string; value: string }) {
  return (
    <div class="p-4">
      <div class="mb-1 text-2xs font-semibold uppercase tracking-wider text-text-muted">
        {props.label}
      </div>
      <div class="truncate font-mono text-sm text-text">{props.value}</div>
    </div>
  )
}

function AccountPanel() {
  const { t } = useI18n()
  const auth = useOptionalAuth()
  const navigate = useInRouter() ? useNavigate() : undefined
  const [loggingOut, setLoggingOut] = createSignal(false)

  onSettled(() => {
    void auth?.ensureLoaded()
  })

  const handleLogout = async () => {
    if (!auth || loggingOut()) return
    setLoggingOut(true)
    try {
      await auth.logout()
      navigate?.('/login')
    } finally {
      setLoggingOut(false)
    }
  }

  return (
    <Show when={auth}>
      {(currentAuth) => (
        <Show
          when={currentAuth().user()}
          fallback={
            <Show when={currentAuth().checked()}>
              <div
                class="flex flex-wrap items-center justify-between gap-3 px-4 py-3"
                data-testid="home-guest"
              >
                <p class="m-0 text-sm text-text-muted">{t('auth.account.guestPrompt')}</p>
                <div class="flex flex-wrap items-center gap-2">
                  <Button variant="primary" size="sm" href="/login" data-testid="home-login">
                    {t('auth.actions.logIn')}
                  </Button>
                  <Button
                    variant="secondary"
                    size="sm"
                    href="/register"
                    data-testid="home-register"
                  >
                    {t('auth.actions.register')}
                  </Button>
                </div>
              </div>
            </Show>
          }
        >
          {(account) => (
            <div
              class="flex flex-wrap items-center justify-between gap-3 px-4 py-3"
              data-testid="home-account"
            >
              <div class="flex min-w-0 flex-wrap items-center gap-2">
                <span class="text-xs font-semibold uppercase tracking-wider text-text-muted">
                  {t('auth.account.signedInAs')}
                </span>
                <span class="truncate font-mono text-sm text-text" data-testid="home-account-email">
                  {account().email}
                </span>
              </div>
              <Button
                variant="secondary"
                size="sm"
                loading={loggingOut()}
                onClick={() => void handleLogout()}
                data-testid="home-logout"
              >
                {t('auth.actions.logout')}
              </Button>
            </div>
          )}
        </Show>
      )}
    </Show>
  )
}

export default function HomePage() {
  const { t } = useI18n()

  return (
    <section class="d2d-grid border-b border-border" data-testid="home-page">
      <div class="px-4 py-5">
        <h1 class="m-0 text-lg font-bold tracking-tight text-text">{t('home.title')}</h1>
        <p class="m-0 mt-1 text-sm text-text-muted">{t('home.subtitle')}</p>
      </div>
      <ServerStatusCard />
      <AccountPanel />
    </section>
  )
}
