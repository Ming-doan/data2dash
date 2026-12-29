import { createEffect, createSignal, Match, Show, Switch } from 'solid-js'
import IconCircleCheck from '~icons/lucide/circle-check'
import IconLoaderCircle from '~icons/lucide/loader-circle'
import IconX from '~icons/lucide/x'
import { translateApiError } from '../../api/errors'
import { Button, IconButton, Skeleton } from '../../components'
import { useI18n } from '../../i18n/context'
import { getInstallGuide, type InstallGuide, type Runner } from './api'
import { CommandLine } from './CommandLine'
import { InstallCommands } from './InstallCommands'
import { RunnerBanner } from './RunnerBanner'
import { SignInChoices } from './SignInChoices'

const DOCKER_GUIDE = 'https://docs.docker.com/get-docker/'

/** A code that the server showed once. It lives only here. */
export interface ShownCode {
  code: string
  /** When it stops working, by the clock of this browser. */
  expiresAt: number
}

export interface ConnectGuideProps {
  /** Nothing when the runner is gone. */
  runner: Runner | undefined
  /** The runner has stayed connected once since the guide opened. */
  settled: boolean
  pairing: ShownCode
  renewing: boolean
  renewError: string | undefined
  onNewCode: () => void
  onClose: () => void
}

function Fingerprint(props: { runner: Runner }) {
  const { t } = useI18n()
  return (
    <Show when={props.runner.keys}>
      {(keys) => (
        <div class="flex flex-col gap-1">
          <p class="m-0 text-sm text-text">{t('runners.guide.compareFingerprint')}</p>
          <code class="font-mono text-sm font-semibold text-text" data-testid="guide-fingerprint">
            {keys().fingerprint}
          </code>
        </div>
      )}
    </Show>
  )
}

function Waiting(props: { text: string }) {
  return (
    <p class="m-0 flex items-center gap-2 text-sm font-medium text-text">
      <IconLoaderCircle class="size-4 shrink-0 animate-spin" aria-hidden="true" />
      <span>{props.text}</span>
    </p>
  )
}

function Connection(props: ConnectGuideProps & { expired: boolean }) {
  const { t } = useI18n()

  const newCode = (variant: 'primary' | 'secondary') => (
    <div class="flex flex-col items-start gap-1">
      <Button
        variant={variant}
        size="sm"
        loading={props.renewing}
        onClick={props.onNewCode}
        data-testid="guide-new-code"
      >
        {t('runners.guide.newCode')}
      </Button>
      <Show when={props.renewError}>
        {(message) => (
          <p role="alert" class="m-0 text-xs text-status-err">
            {message()}
          </p>
        )}
      </Show>
    </div>
  )

  return (
    <div class="flex min-w-0 flex-col gap-3" aria-live="polite" data-testid="guide-connection">
      <Show
        when={props.runner}
        fallback={<p class="m-0 text-sm text-text">{t('runners.guide.removed')}</p>}
      >
        {(runner) => (
          <Switch>
            <Match when={runner().status === 'online' && props.settled}>
              <p
                class="m-0 flex items-center gap-2 text-sm font-semibold text-status-ok"
                data-testid="guide-connected"
              >
                <IconCircleCheck class="size-4 shrink-0" aria-hidden="true" />
                {t('runners.guide.connected', { name: runner().name })}
              </p>
              <Fingerprint runner={runner()} />
              <div>
                <Button
                  variant="primary"
                  size="sm"
                  onClick={props.onClose}
                  data-testid="guide-done"
                >
                  {t('runners.guide.done')}
                </Button>
              </div>
            </Match>
            <Match
              when={
                runner().status === 'update_needed' ||
                (runner().status === 'offline' && props.settled)
              }
            >
              <RunnerBanner runner={runner()} />
            </Match>
            <Match when={runner().status === 'offline' || runner().status === 'online'}>
              <div class="flex flex-col gap-3" data-testid="guide-paired">
                <Waiting text={t('runners.guide.paired')} />
                <Fingerprint runner={runner()} />
                <p class="m-0 text-sm text-text-muted">{t('runners.guide.pairedStopped')}</p>
                <p class="m-0 text-sm text-text-muted">{t('runners.guide.pairedByOther')}</p>
              </div>
            </Match>
            <Match when={props.expired}>
              <p role="alert" class="m-0 text-sm text-status-warn" data-testid="guide-expired">
                {t('runners.guide.expired')}
              </p>
              {newCode('primary')}
            </Match>
            <Match when={!props.expired}>
              <Waiting text={t('runners.guide.waiting')} />
              <p class="m-0 text-sm text-text-muted">{t('runners.guide.codeRefused')}</p>
              {newCode('secondary')}
            </Match>
          </Switch>
        )}
      </Show>
    </div>
  )
}

/** The two steps that connect a runner: run the installer, then wait. */
export function ConnectGuide(props: ConnectGuideProps) {
  const { t, locale } = useI18n()
  const [guide, setGuide] = createSignal<InstallGuide | undefined>(undefined)
  const [loadError, setLoadError] = createSignal<string | undefined>(undefined)
  const [expired, setExpired] = createSignal(false)

  const load = async () => {
    setLoadError(undefined)
    try {
      setGuide(await getInstallGuide())
    } catch (err) {
      setLoadError(translateApiError(t, err))
    }
  }

  createEffect(
    () => true,
    () => void load(),
  )

  createEffect(
    () => props.pairing.expiresAt,
    (expiresAt) => {
      setExpired(false)
      const timer = setTimeout(() => setExpired(true), Math.max(0, expiresAt - Date.now()))
      return () => clearTimeout(timer)
    },
  )

  const waitsForCode = () => props.runner?.status === 'not_paired'
  const until = () =>
    new Intl.DateTimeFormat(locale(), { timeStyle: 'short' }).format(
      new Date(props.pairing.expiresAt),
    )

  return (
    <div class="d2d-grid border border-accent" data-testid="connect-guide">
      <div class="flex items-start justify-between gap-3 p-4">
        <div class="min-w-0">
          <h3 class="m-0 text-base font-semibold text-text">{t('runners.guide.title')}</h3>
          <p class="m-0 mt-1 text-sm text-text-muted">
            {t('runners.guide.needs')}{' '}
            <a
              class="font-medium text-accent-fg underline"
              href={DOCKER_GUIDE}
              target="_blank"
              rel="noreferrer noopener"
            >
              {t('runners.guide.getDocker')}
            </a>
          </p>
        </div>
        <IconButton
          label={t('runners.guide.close')}
          variant="ghost"
          size="sm"
          icon={<IconX class="size-4" aria-hidden="true" />}
          onClick={props.onClose}
          data-testid="guide-close"
        />
      </div>

      <div class="flex min-w-0 flex-col gap-3 p-4">
        <h4 class="m-0 text-sm font-semibold text-text">{t('runners.guide.stepInstall')}</h4>
        <Show
          when={guide()}
          fallback={
            <Show when={loadError()} fallback={<Skeleton variant="text" lines={2} />}>
              {(message) => (
                <div class="flex flex-col items-start gap-2">
                  <p role="alert" class="m-0 text-sm text-status-err">
                    {message()}
                  </p>
                  <Button variant="secondary" size="sm" onClick={() => void load()}>
                    {t('runners.retry')}
                  </Button>
                </div>
              )}
            </Show>
          }
        >
          {(found) => <InstallCommands guide={found()} />}
        </Show>

        <Show when={waitsForCode() && !expired()}>
          <div class="flex min-w-0 flex-col gap-1.5">
            <p class="m-0 text-sm text-text">{t('runners.guide.typeCode')}</p>
            <div class="max-w-xs">
              <CommandLine
                text={props.pairing.code}
                copyLabel={t('runners.guide.copyCode')}
                data-testid="pairing-code"
              />
            </div>
            <p class="m-0 text-xs text-text-muted">
              {t('runners.guide.codeValid', { time: until() })}
            </p>
          </div>
        </Show>
      </div>

      <div class="flex min-w-0 flex-col gap-3 p-4">
        <h4 class="m-0 text-sm font-semibold text-text">{t('runners.guide.stepWait')}</h4>
        <Connection {...props} expired={expired()} />
      </div>

      <div class="flex min-w-0 flex-col gap-3 p-4">
        <h4 class="m-0 text-sm font-semibold text-text">{t('runners.signIn.title')}</h4>
        <SignInChoices />
      </div>
    </div>
  )
}
