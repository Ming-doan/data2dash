import { Show } from 'solid-js'
import { Tabs } from '../../components'
import { useI18n } from '../../i18n/context'
import type { InstallGuide } from './api'
import { CommandLine } from './CommandLine'

const LINK = 'font-medium text-accent-fg underline'

function ScriptLinks(props: { serverUrl: string; script: string }) {
  const { t } = useI18n()
  return (
    <p class="m-0 mt-2 flex flex-wrap gap-x-3 text-xs text-text-muted">
      <a
        class={LINK}
        href={`${props.serverUrl}/${props.script}`}
        target="_blank"
        rel="noreferrer noopener"
      >
        {t('runners.guide.readScript')}
      </a>
      <a
        class={LINK}
        href={`${props.serverUrl}/${props.script}.sha256`}
        target="_blank"
        rel="noreferrer noopener"
      >
        {t('runners.guide.checksum')}
      </a>
    </p>
  )
}

/** The one line that installs a runner, for each kind of terminal. */
export function InstallCommands(props: { guide: InstallGuide }) {
  const { t } = useI18n()

  return (
    <div class="flex min-w-0 flex-col gap-2">
      <Show when={!props.guide.has_runner_image}>
        <p
          role="alert"
          class="m-0 rounded-sm border border-status-err bg-status-err-bg px-3 py-2 text-sm text-text"
          data-testid="runner-no-image"
        >
          {t('runners.guide.noImage')}
        </p>
      </Show>
      <div class="rounded-sm border border-border">
        <Tabs
          data-testid="install-commands"
          items={[
            {
              value: 'shell',
              label: t('runners.guide.shellTab'),
              content: () => (
                <>
                  <CommandLine
                    text={props.guide.shell}
                    copyLabel={t('runners.copyCommand')}
                    data-testid="install-shell"
                  />
                  <ScriptLinks serverUrl={props.guide.server_url} script="install.sh" />
                </>
              ),
            },
            {
              value: 'powershell',
              label: t('runners.guide.powershellTab'),
              content: () => (
                <>
                  <CommandLine
                    text={props.guide.powershell}
                    copyLabel={t('runners.copyCommand')}
                    data-testid="install-powershell"
                  />
                  <ScriptLinks serverUrl={props.guide.server_url} script="install.ps1" />
                </>
              ),
            },
          ]}
        />
      </div>
    </div>
  )
}
