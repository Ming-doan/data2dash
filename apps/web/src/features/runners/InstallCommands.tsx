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

function packageBaseUrl(checksumsUrl: string): string {
  return checksumsUrl.replace(/\/[^/]+$/, '')
}

function NativeSystemdContent(props: { guide: InstallGuide }) {
  const { t } = useI18n()
  const setupCommand = () => `sudo data2dash setup --server-url ${props.guide.server_url}`

  return (
    <Show
      when={props.guide.native_linux}
      fallback={
        <div class="flex flex-col gap-2" data-testid="native-packages-unavailable">
          <p class="m-0 text-xs text-text-muted">{t('runners.guide.noPackages')}</p>
          <CommandLine
            text={setupCommand()}
            copyLabel={t('runners.copyCommand')}
            data-testid="install-native-fallback"
          />
        </div>
      }
    >
      {(pkg) => {
        const base = () => packageBaseUrl(pkg().checksums_url)
        const pkgVersion = () => pkg().version.replaceAll('-', '~')
        const debCommand = () =>
          `arch=$(dpkg --print-architecture) && curl -fsSLO "${base()}/data2dash-runner_${pkgVersion()}-1_\${arch}.deb" && curl -fsSL "${pkg().checksums_url}" | sha256sum --ignore-missing --check && sudo apt install "./data2dash-runner_${pkgVersion()}-1_\${arch}.deb" && ${setupCommand()}`
        const rpmCommand = () =>
          `arch=$(uname -m) && curl -fsSLO "${base()}/data2dash-runner-${pkgVersion()}-1.\${arch}.rpm" && curl -fsSL "${pkg().checksums_url}" | sha256sum --ignore-missing --check && sudo dnf install "./data2dash-runner-${pkgVersion()}-1.\${arch}.rpm" && ${setupCommand()}`
        const attestCommand = () =>
          `gh attestation verify data2dash-runner_* --repo ${pkg().attestation_repo}`

        return (
          <div class="flex flex-col gap-3" data-testid="install-native-linux">
            <div class="flex flex-col gap-1">
              <p class="m-0 text-xs font-medium text-text">{t('runners.guide.debHeading')}</p>
              <CommandLine
                text={debCommand()}
                copyLabel={t('runners.copyCommand')}
                data-testid="install-native-deb"
              />
            </div>
            <div class="flex flex-col gap-1">
              <p class="m-0 text-xs font-medium text-text">{t('runners.guide.rpmHeading')}</p>
              <CommandLine
                text={rpmCommand()}
                copyLabel={t('runners.copyCommand')}
                data-testid="install-native-rpm"
              />
            </div>
            <Show when={pkg().attestation_repo}>
              <div class="flex flex-col gap-1">
                <p class="m-0 text-xs text-text-muted">{t('runners.guide.verifyAttestation')}</p>
                <CommandLine
                  text={attestCommand()}
                  copyLabel={t('runners.copyCommand')}
                  data-testid="install-native-attest"
                />
              </div>
            </Show>
            <p class="m-0 flex flex-wrap gap-x-3 text-xs text-text-muted">
              <span>{t('runners.guide.packagesVersion', { version: pkg().version })}</span>
              <a class={LINK} href={pkg().checksums_url} target="_blank" rel="noreferrer noopener">
                {t('runners.guide.checksum')}
              </a>
              <a class={LINK} href={pkg().deb_amd64_url} target="_blank" rel="noreferrer noopener">
                {t('runners.guide.downloadDeb', { arch: 'amd64' })}
              </a>
              <a class={LINK} href={pkg().deb_arm64_url} target="_blank" rel="noreferrer noopener">
                {t('runners.guide.downloadDeb', { arch: 'arm64' })}
              </a>
              <a class={LINK} href={pkg().rpm_amd64_url} target="_blank" rel="noreferrer noopener">
                {t('runners.guide.downloadRpm', { arch: 'x86_64' })}
              </a>
              <a class={LINK} href={pkg().rpm_arm64_url} target="_blank" rel="noreferrer noopener">
                {t('runners.guide.downloadRpm', { arch: 'aarch64' })}
              </a>
            </p>
          </div>
        )
      }}
    </Show>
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
              value: 'linux-systemd',
              label: t('runners.guide.linuxSystemdTab'),
              content: () => <NativeSystemdContent guide={props.guide} />,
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
