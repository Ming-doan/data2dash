import type { RouteSectionProps } from '@solidjs/router'
import { Errored, Loading } from 'solid-js'
import { useLiveSocket } from '../api/wsContext'
import { translateSocketState } from '../api/wsLabel'
import { type Locale, useI18n } from '../i18n/context'
import { type ThemePreference, useTheme } from '../theme/context'
import { ErrorPage } from './ErrorPage'

export function AppLayout(props: RouteSectionProps) {
  const { t, locale, setLocale } = useI18n()
  const { theme, setTheme } = useTheme()
  const liveSocket = useLiveSocket()

  return (
    <div class="d2d-shell">
      <header class="d2d-header">
        <div class="d2d-controls">
          <a href="/" class="d2d-brand">
            <span class="d2d-brand-mark" aria-hidden="true" />
            <span>{t('shell.brand')}</span>
          </a>
          <nav class="d2d-nav" aria-label={t('shell.nav.label')}>
            <a href="/">{t('shell.nav.home')}</a>
          </nav>
        </div>
        <div class="d2d-controls">
          <span class="d2d-badge" data-state={liveSocket.state()} data-testid="ws-status">
            <span class="d2d-badge-dot" aria-hidden="true" />
            <span>{translateSocketState(t, liveSocket.state())}</span>
          </span>
          <label class="d2d-control">
            <span class="d2d-control-label">{t('shell.theme.label')}</span>
            <select
              class="d2d-select"
              data-testid="theme-select"
              value={theme()}
              onChange={(event) => setTheme(event.currentTarget.value as ThemePreference)}
            >
              <option value="system">{t('shell.theme.system')}</option>
              <option value="light">{t('shell.theme.light')}</option>
              <option value="dark">{t('shell.theme.dark')}</option>
            </select>
          </label>
          <label class="d2d-control">
            <span class="d2d-control-label">{t('shell.language.label')}</span>
            <select
              class="d2d-select"
              data-testid="locale-select"
              value={locale()}
              onChange={(event) => setLocale(event.currentTarget.value as Locale)}
            >
              <option value="en">{t('shell.language.en')}</option>
              <option value="vi">{t('shell.language.vi')}</option>
            </select>
          </label>
        </div>
      </header>
      <main class="d2d-main">
        <Errored fallback={(_err, reset) => <ErrorPage onReset={reset} />}>
          <Loading>{props.children}</Loading>
        </Errored>
      </main>
    </div>
  )
}
