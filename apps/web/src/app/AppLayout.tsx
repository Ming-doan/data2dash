import type { RouteSectionProps } from '@solidjs/router'
import { createMemo, Errored, Loading } from 'solid-js'
import type { WsConnectionState } from '../api/ws'
import { useLiveSocket } from '../api/wsContext'
import { translateSocketState } from '../api/wsLabel'
import { Badge, type BadgeVariant, Select, ToastRegion, TopBar } from '../components'
import { type Locale, useI18n } from '../i18n/context'
import { type ThemePreference, useTheme } from '../theme/context'
import { ErrorPage } from './ErrorPage'

function socketBadgeVariant(state: WsConnectionState): BadgeVariant {
  if (state === 'connected') return 'ok'
  if (state === 'connecting' || state === 'reconnecting') return 'warn'
  return 'err'
}

export function AppLayout(props: RouteSectionProps) {
  const { t, locale, setLocale } = useI18n()
  const { theme, setTheme } = useTheme()
  const liveSocket = useLiveSocket()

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
