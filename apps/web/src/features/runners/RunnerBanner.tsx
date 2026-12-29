import { Match, Show, Switch } from 'solid-js'
import IconTriangleAlert from '~icons/lucide/triangle-alert'
import { useI18n } from '../../i18n/context'
import type { Runner } from './api'
import { CommandLine } from './CommandLine'

/** Whether the runner needs its owner to act. */
export function needsAction(runner: Runner): boolean {
  return runner.status === 'offline' || runner.status === 'update_needed' || runner.connected_twice
}

/** What is wrong with a runner, and the next step. Only its owner sees this. */
export function RunnerBanner(props: { runner: Runner }) {
  const { t } = useI18n()

  return (
    <Show when={needsAction(props.runner)}>
      <div
        role="status"
        class="flex items-start gap-2.5 rounded-sm border border-status-warn bg-status-warn-bg px-3 py-2.5 text-sm text-text"
        data-testid="runner-banner"
      >
        <IconTriangleAlert class="mt-0.5 size-4 shrink-0 text-status-warn" aria-hidden="true" />
        <div class="flex min-w-0 flex-1 flex-col gap-2">
          <Switch>
            <Match when={props.runner.connected_twice}>
              <p class="m-0 font-semibold">
                {t('runners.banner.twiceTitle', { name: props.runner.name })}
              </p>
              <p class="m-0">{t('runners.banner.twiceStep')}</p>
            </Match>
            <Match when={props.runner.status === 'update_needed'}>
              <p class="m-0 font-semibold">
                {t('runners.banner.updateTitle', { name: props.runner.name })}
              </p>
              <p class="m-0">{t('runners.banner.updateStep')}</p>
              <CommandLine text="data2dash update" copyLabel={t('runners.copyCommand')} />
            </Match>
            <Match when={props.runner.status === 'offline'}>
              <p class="m-0 font-semibold">
                {t('runners.banner.offlineTitle', { name: props.runner.name })}
              </p>
              <p class="m-0">{t('runners.banner.offlineStep')}</p>
              <CommandLine text="data2dash start" copyLabel={t('runners.copyCommand')} />
              <p class="m-0 text-text-muted">{t('runners.banner.offlineElse')}</p>
              <CommandLine text="data2dash logs" copyLabel={t('runners.copyCommand')} />
            </Match>
          </Switch>
        </div>
      </div>
    </Show>
  )
}
