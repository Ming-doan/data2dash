import { Button } from '../components'
import { useI18n } from '../i18n/context'

export function NotFoundPage() {
  const { t } = useI18n()

  return (
    <section
      class="flex flex-col items-start gap-3 border-b border-border px-4 py-5"
      data-testid="not-found-page"
    >
      <h1 class="m-0 text-lg font-bold text-text">{t('notFound.title')}</h1>
      <p class="m-0 text-sm text-text-muted">{t('notFound.description')}</p>
      <div class="flex flex-wrap gap-2 pt-1">
        <Button variant="primary" href="/app">
          {t('notFound.goHome')}
        </Button>
      </div>
    </section>
  )
}
