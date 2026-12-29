import { translateApiError } from '../../api/errors'
import { Button } from '../../components'
import { useI18n } from '../../i18n/context'

/** The list of runners could not be read. Nothing is known from that, so say it and offer to retry. */
export function RunnerListError(props: { error: unknown; onRetry: () => void }) {
  const { t } = useI18n()

  return (
    <div class="flex flex-col items-start gap-2">
      <p role="alert" class="m-0 text-sm text-status-err">
        {t('runners.loadError', { reason: translateApiError(t, props.error) })}
      </p>
      <Button variant="secondary" size="sm" onClick={props.onRetry} data-testid="runners-retry">
        {t('runners.retry')}
      </Button>
    </div>
  )
}
