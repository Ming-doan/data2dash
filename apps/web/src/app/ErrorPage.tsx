import { useI18n } from '../i18n/context'

export interface ErrorPageProps {
  onReset?: () => void
}

export function ErrorPage(props: ErrorPageProps) {
  const { t } = useI18n()

  return (
    <main class="d2d-main">
      <section class="d2d-card" role="alert" data-testid="error-page">
        <h1>{t('errorPage.title')}</h1>
        <p>{t('errorPage.description')}</p>
        <div class="d2d-actions">
          {props.onReset && (
            <button type="button" class="d2d-button d2d-button-primary" onClick={props.onReset}>
              {t('errorPage.retry')}
            </button>
          )}
          <a href="/" class="d2d-button">
            {t('errorPage.goHome')}
          </a>
        </div>
      </section>
    </main>
  )
}
