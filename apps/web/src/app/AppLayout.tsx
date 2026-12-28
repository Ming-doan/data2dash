import { type RouteSectionProps, useInRouter, useNavigate } from '@solidjs/router'
import { createEffect, createMemo, Errored, Loading, onSettled, Show } from 'solid-js'
import type { WsConnectionState } from '../api/ws'
import { useLiveSocket } from '../api/wsContext'
import { translateSocketState } from '../api/wsLabel'
import { Badge, type BadgeVariant, Button, Select, ToastRegion, TopBar } from '../components'
import { useOptionalAuth } from '../features/auth/context'
import { type Locale, useI18n } from '../i18n/context'
import { type ThemePreference, useTheme } from '../theme/context'
import { ErrorPage } from './ErrorPage'

const AUTH_PATHS = new Set([
  '/login',
  '/register',
  '/check-email',
  '/verify',
  '/forgot-password',
  '/reset-password',
])

function socketBadgeVariant(state: WsConnectionState): BadgeVariant {
  if (state === 'connected') return 'ok'
  if (state === 'connecting' || state === 'reconnecting') return 'warn'
  return 'err'
}

export function AppLayout(props: RouteSectionProps) {
  const { t, locale, setLocale } = useI18n()
  const { theme, setTheme } = useTheme()
  const liveSocket = useLiveSocket()
  const auth = useOptionalAuth()
  const navigate = useInRouter() ? useNavigate() : undefined

  const isAuthRoute = createMemo(() => AUTH_PATHS.has(props.location.pathname))

  onSettled(() => {
    void auth?.ensureLoaded()
  })

  createEffect(
    () => auth?.sessionExpired(),
    (expired) => {
      if (expired && auth && navigate) {
        auth.clearSessionExpired()
        navigate('/login?error=session_expired', { replace: true })
      }
    },
  )

  const handleLogout = async () => {
    if (!auth) return
    await auth.logout()
    navigate?.('/login')
  }

  const themeOptions = createMemo(() => [
    { value: 'system' as const, label: t('shell.theme.system') },
    { value: 'light' as const, label: t('shell.theme.light') },
    { value: 'dark' as const, label: t('shell.theme.dark') },
  ])

  const localeOptions = createMemo(() => [
    { value: 'en' as const, label: t('shell.language.en') },
    { value: 'vi' as const, label: t('shell.language.vi') },
  ])

  const backControl = createMemo(() => ({
    label: t('shell.back'),
    href: '/app',
    disabled: props.location.pathname === '/app',
  }))

  return (
    <div class="d2d-shell">
      <TopBar
        back={backControl()}
        logoHref="/app"
        wordmark={t('shell.brand')}
        nav={
          <nav class="flex items-center gap-4 text-sm" aria-label={t('shell.nav.label')}>
            <a
              href="/app"
              class="font-medium text-text-muted no-underline hover:text-text data-[active]:font-semibold data-[active]:text-accent-fg"
            >
              {t('shell.nav.home')}
            </a>
          </nav>
        }
        actions={
          <>
            <Show when={auth?.user()}>
              {(account) => (
                <div class="flex items-center gap-2" data-testid="topbar-account">
                  <span
                    class="max-w-48 truncate font-mono text-xs text-text-muted"
                    data-testid="topbar-account-email"
                  >
                    {account().email}
                  </span>
                  <Button
                    variant="ghost"
                    size="sm"
                    onClick={() => void handleLogout()}
                    data-testid="topbar-logout"
                  >
                    {t('auth.actions.logout')}
                  </Button>
                </div>
              )}
            </Show>
            <Show when={auth && !auth.user() && !isAuthRoute()}>
              <Button variant="secondary" size="sm" href="/login" data-testid="topbar-login">
                {t('auth.actions.logIn')}
              </Button>
            </Show>
            <Badge
              variant={socketBadgeVariant(liveSocket.state())}
              dot
              data-state={liveSocket.state()}
              data-testid="ws-status"
            >
              {translateSocketState(t, liveSocket.state())}
            </Badge>
            <Select<ThemePreference>
              label={t('shell.theme.label')}
              hideLabel
              data-testid="theme-select"
              value={theme()}
              onChange={setTheme}
              options={themeOptions()}
              triggerClass="h-7 min-w-24 text-xs"
            />
            <Select<Locale>
              label={t('shell.language.label')}
              hideLabel
              data-testid="locale-select"
              value={locale()}
              onChange={setLocale}
              options={localeOptions()}
              triggerClass="h-7 min-w-32 text-xs"
            />
          </>
        }
      />
      <main class="min-w-0">
        <Errored fallback={(_err, reset) => <ErrorPage onReset={reset} />}>
          <Loading>{props.children}</Loading>
        </Errored>
      </main>
      <ToastRegion />
    </div>
  )
}
