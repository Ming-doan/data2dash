import IconLoaderCircle from '~icons/lucide/loader-circle'
import { translateApiError } from '../../api/errors'
import { Button, Skeleton } from '../../components'
import { useI18n } from '../../i18n/context'

export function LoadError(props: { error: unknown; onRetry: () => void }) {
  const { t } = useI18n()
  return (
    <div
      role="alert"
      class="flex flex-col items-start gap-3 rounded-sm border border-status-err bg-status-err-bg p-3"
      data-testid="load-error"
    >
      <p class="m-0 text-sm text-status-err">
        {t('sources.loadError', { reason: translateApiError(t, props.error) })}
      </p>
      <Button variant="secondary" size="sm" onClick={() => props.onRetry()}>
        {t('projects.retry')}
      </Button>
    </div>
  )
}

export function PageLoading() {
  const { t } = useI18n()
  return (
    <div class="p-4" data-testid="sources-loading">
      <span class="sr-only">{t('sources.loading')}</span>
      <Skeleton variant="text" lines={3} />
    </div>
  )
}

/** Something that takes a while, said also to a screen reader. */
export function Working(props: { text: string }) {
  return (
    <p role="status" class="m-0 flex items-center gap-2 text-sm text-text">
      <IconLoaderCircle
        class="size-4 shrink-0 animate-spin motion-reduce:animate-none"
        aria-hidden="true"
      />
      <span>{props.text}</span>
    </p>
  )
}
