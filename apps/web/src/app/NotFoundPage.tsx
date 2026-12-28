import { useI18n } from '../i18n/context'

export function NotFoundPage() {
  const { t } = useI18n()

  return (
    <section class="d2d-card" data-testid="not-found-page">
      <h1>{t('notFound.title')}</h1>
      <p>{t('notFound.description')}</p>
      <div class="d2d-actions">
        <a href="/" class="d2d-button d2d-button-primary">
          {t('notFound.goHome')}
        </a>
      </div>
    </section>
  )
}
