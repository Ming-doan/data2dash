import { Show } from 'solid-js'
import { Select } from '../../components'
import { useI18n } from '../../i18n/context'
import type { Runner } from './api'
import { statusLabel } from './statusLabel'

/** The value of the choice without a runner. */
export const NO_RUNNER = 'none'

export interface RunnerSelectProps {
  label: string
  /** Nothing while the list loads. */
  runners: Runner[] | undefined
  value: string
  description?: string | undefined
  onChange: (value: string) => void
  'data-testid': string
}

/** Chooses the runner of a project among the paired ones. */
export function RunnerSelect(props: RunnerSelectProps) {
  const { t } = useI18n()
  const paired = () => (props.runners ?? []).filter((runner) => runner.status !== 'not_paired')

  const options = () => [
    { value: NO_RUNNER, label: t('runners.select.none') },
    ...paired().map((runner) => ({
      value: runner.id,
      label: runner.name,
      description: statusLabel(t, runner.status),
    })),
  ]

  return (
    <div class="flex min-w-0 flex-col gap-1.5">
      <Select
        label={props.label}
        description={props.description}
        options={paired().length > 0 ? options() : []}
        value={paired().length > 0 ? props.value : undefined}
        onChange={props.onChange}
        placeholder={t('runners.select.empty')}
        loading={props.runners === undefined}
        disabled={paired().length === 0}
        data-testid={props['data-testid']}
      />
      <Show when={props.runners !== undefined && paired().length === 0}>
        <p class="m-0 text-xs text-text-muted">
          <a class="font-medium text-accent-fg underline" href="/settings?tab=runner">
            {t('runners.select.connect')}
          </a>
        </p>
      </Show>
    </div>
  )
}
