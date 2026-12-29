import { For } from 'solid-js'
import { useI18n } from '../../i18n/context'
import { CommandLine } from './CommandLine'

/** How to look after an installed runner, and what keeps its data. */
export function RunnerCommands() {
  const { t } = useI18n()

  const commands = () => [
    { command: 'data2dash status', text: t('runners.commands.status') },
    { command: 'data2dash stop', text: t('runners.commands.stop') },
    { command: 'data2dash start', text: t('runners.commands.start') },
    { command: 'data2dash login', text: t('runners.commands.login') },
    { command: 'data2dash update', text: t('runners.commands.update') },
    { command: 'data2dash stop --prune', text: t('runners.commands.prune') },
  ]

  return (
    <div class="flex min-w-0 flex-col gap-3" data-testid="runner-commands">
      <div>
        <h3 class="m-0 text-sm font-semibold text-text">{t('runners.commands.title')}</h3>
        <p class="m-0 mt-1 text-sm text-text-muted">{t('runners.commands.description')}</p>
      </div>
      <dl class="m-0 grid max-w-3xl gap-3">
        <For each={commands()} keyed={(item) => item.command}>
          {(item) => (
            <div class="grid gap-1 sm:grid-cols-2 sm:items-center sm:gap-3">
              <dt class="min-w-0">
                <CommandLine text={item().command} copyLabel={t('runners.copyCommand')} />
              </dt>
              <dd class="m-0 text-sm text-text-muted">{item().text}</dd>
            </div>
          )}
        </For>
      </dl>
    </div>
  )
}
