import { Show } from 'solid-js'
import { Button } from '../components'
import { useI18n } from '../i18n/context'

export interface ErrorPageProps {
  onReset?: (() => void) | undefined
}

export function ErrorPage(props: ErrorPageProps) {
  const { t } = useI18n()

  return (
    <section
      class="flex flex-col items-start gap-3 border-b border-border px-4 py-5"
      role="alert"
      data-testid="error-page"
    >
      <h1 class="m-0 text-lg font-bold text-text">{t('errorPage.title')}</h1>
      <p class="m-0 text-sm text-text-muted">{t('errorPage.description')}</p>
      <div class="flex flex-wrap gap-2 pt-1">
        <Show when={props.onReset}>
          {(onReset) => (
            <Button variant="primary" onClick={onReset()}>
              {t('errorPage.retry')}
            </Button>
          )}
        </Show>
        <Button variant="secondary" href="/app">
          {t('errorPage.goHome')}
        </Button>
      </div>
    </section>
  )
}
