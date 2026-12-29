import IconCopy from '~icons/lucide/copy'
import { Button, showToast } from '../../components'
import { useI18n } from '../../i18n/context'

/** The statements that make a user of the database who can only read. */
export function ReadOnlySql(props: { sql: string }) {
  const { t } = useI18n()

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(props.sql)
      showToast({ title: t('sources.sql.copied'), variant: 'ok' })
    } catch {
      showToast({ title: t('sources.sql.copyFailed'), variant: 'err' })
    }
  }

  return (
    <details class="rounded-sm border border-border bg-surface">
      <summary class="cursor-pointer px-3 py-2 text-sm font-medium text-text">
        {t('sources.sql.title')}
      </summary>
      <div class="flex flex-col items-start gap-2 border-t border-border p-3">
        <p class="m-0 text-sm text-text-muted">{t('sources.sql.body')}</p>
        <section
          class="w-full overflow-x-auto rounded-sm border border-border bg-bg"
          // Focus lets the keyboard scroll a long line.
          // biome-ignore lint/a11y/noNoninteractiveTabindex: a region that scrolls needs it.
          tabindex={0}
          aria-label={t('sources.sql.title')}
        >
          <pre class="m-0 p-2.5 text-xs select-all" data-testid="read-only-sql">
            <code>{props.sql}</code>
          </pre>
        </section>
        <Button
          variant="secondary"
          size="sm"
          onClick={() => void copy()}
          leadingIcon={<IconCopy class="size-3.5" aria-hidden="true" />}
        >
          {t('sources.sql.copy')}
        </Button>
      </div>
    </details>
  )
}
