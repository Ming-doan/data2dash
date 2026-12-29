import { For } from 'solid-js'
import { useI18n } from '../../i18n/context'
import { CommandLine } from './CommandLine'

/** The choices of the setup wizard, and what to have at hand for each. */
export function SignInChoices() {
  const { t } = useI18n()

  const programs = () => [
    {
      id: 'claude',
      name: 'Claude Code',
      choices: [
        { name: t('runners.signIn.claudePlan'), prepare: t('runners.signIn.claudePlanPrepare') },
        { name: t('runners.signIn.console'), prepare: t('runners.signIn.consolePrepare') },
        {
          name: t('runners.signIn.anthropicKey'),
          prepare: t('runners.signIn.anthropicKeyPrepare'),
        },
      ],
    },
    {
      id: 'codex',
      name: 'Codex',
      choices: [
        { name: t('runners.signIn.openaiKey'), prepare: t('runners.signIn.openaiKeyPrepare') },
        { name: t('runners.signIn.chatgpt'), prepare: t('runners.signIn.chatgptPrepare') },
        { name: t('runners.signIn.provider'), prepare: t('runners.signIn.providerPrepare') },
        { name: t('runners.signIn.azure'), prepare: t('runners.signIn.azurePrepare') },
      ],
    },
  ]

  return (
    <div class="flex min-w-0 flex-col gap-3" data-testid="sign-in-choices">
      <p class="m-0 text-sm text-text-muted">{t('runners.signIn.intro')}</p>
      <For each={programs()} keyed={(program) => program.id}>
        {(program) => (
          <div>
            <h5 class="m-0 text-xs font-semibold text-text">{program().name}</h5>
            <dl class="m-0 mt-1 divide-y divide-border rounded-sm border border-border text-sm">
              <For each={program().choices} keyed={false}>
                {(choice) => (
                  <div class="grid gap-1 px-3 py-2 sm:grid-cols-3 sm:gap-3">
                    <dt class="font-medium text-text">{choice().name}</dt>
                    <dd class="m-0 text-text-muted sm:col-span-2">{choice().prepare}</dd>
                  </div>
                )}
              </For>
            </dl>
          </div>
        )}
      </For>
      <p class="m-0 text-sm text-text-muted">{t('runners.signIn.again')}</p>
      <CommandLine text="data2dash login" copyLabel={t('runners.copyCommand')} />
    </div>
  )
}
