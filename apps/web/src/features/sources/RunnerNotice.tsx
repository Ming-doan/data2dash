import { Show } from 'solid-js'
import { useI18n } from '../../i18n/context'
import type { Runner } from '../runners/api'
import { RunnerBanner } from '../runners/RunnerBanner'

/** That the runner of the project is away, what this means here and what to do. */
export function RunnerNotice(props: { runner: Runner | undefined }) {
  const { t } = useI18n()
  return (
    <Show when={props.runner && props.runner.status !== 'online' ? props.runner : undefined}>
      {(runner) => (
        <div class="flex flex-col gap-2" data-testid="source-runner-offline">
          <RunnerBanner runner={runner()} />
          <p class="m-0 text-sm text-text">{t('sources.runnerAway')}</p>
        </div>
      )}
    </Show>
  )
}
