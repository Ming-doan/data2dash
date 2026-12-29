import IconCopy from '~icons/lucide/copy'
import { IconButton, showToast } from '../../components'
import { useI18n } from '../../i18n/context'

export interface CommandLineProps {
  /** A command or a code, shown as it is typed. */
  text: string
  copyLabel: string
  'data-testid'?: string | undefined
}

export function CommandLine(props: CommandLineProps) {
  const { t } = useI18n()

  const copy = async () => {
    try {
      await navigator.clipboard.writeText(props.text)
      showToast({ title: t('runners.copied'), variant: 'ok' })
    } catch {
      showToast({ title: t('runners.copyFailed'), variant: 'err' })
    }
  }

  return (
    <div class="flex min-w-0 items-center gap-2 rounded-sm border border-border bg-surface py-1 pr-1 pl-2.5">
      <code
        class="min-w-0 flex-1 overflow-x-auto py-1 font-mono text-sm whitespace-nowrap text-text select-all"
        data-testid={props['data-testid']}
      >
        {props.text}
      </code>
      <IconButton
        label={props.copyLabel}
        variant="ghost"
        size="sm"
        icon={<IconCopy class="size-3.5" aria-hidden="true" />}
        onClick={() => void copy()}
      />
    </div>
  )
}
