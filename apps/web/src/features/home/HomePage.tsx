import { createMemo, createSignal, Errored, Loading } from 'solid-js'
import { fetchServerAbout } from '../../api/client'
import { translateApiError } from '../../api/errors'
import { useLiveSocket } from '../../api/wsContext'
import { translateSocketState } from '../../api/wsLabel'
import { useI18n } from '../../i18n/context'
import { useTheme } from '../../theme/context'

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
        <div class="d2d-card" data-testid="server-status-error">
          <p>{t('home.serverUnavailable', { reason: translateApiError(t, err()) })}</p>
          <div class="d2d-actions">
            <button
              type="button"
              class="d2d-button"
              onClick={() => {
                setReloadCount((n) => n + 1)
                reset()
              }}
            >
              {t('home.retry')}
            </button>
          </div>
        </div>
      )}
    >
      <Loading fallback={<p class="d2d-card">{t('home.loading')}</p>}>
        <div class="d2d-meta" data-testid="server-status">
          <div class="d2d-meta-item">
            <div class="d2d-meta-label">{t('home.serverLabel')}</div>
            <div class="d2d-meta-value">{about().name}</div>
          </div>
          <div class="d2d-meta-item">
            <div class="d2d-meta-label">{t('home.versionLabel')}</div>
            <div class="d2d-meta-value">{about().version}</div>
          </div>
          <div class="d2d-meta-item">
            <div class="d2d-meta-label">{t('home.liveLabel')}</div>
            <div class="d2d-meta-value">{translateSocketState(t, liveSocket.state())}</div>
          </div>
          <div class="d2d-meta-item">
            <div class="d2d-meta-label">{t('home.themeLabel')}</div>
            <div class="d2d-meta-value">{themeLabel()}</div>
          </div>
        </div>
      </Loading>
    </Errored>
  )
}

export default function HomePage() {
  const { t } = useI18n()

  return (
    <section class="d2d-card" data-testid="home-page">
      <h1>{t('home.title')}</h1>
      <p>{t('home.subtitle')}</p>
      <ServerStatusCard />
    </section>
  )
}
