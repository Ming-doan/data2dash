import { For, Show } from 'solid-js'
import { Button } from '../../components'
import { useI18n } from '../../i18n/context'
import { AgentStatusCard } from './AgentStatusCard'
import type { Runner } from './api'
import { RunnerBanner } from './RunnerBanner'
import { RunnerStatusBadge } from './RunnerStatusBadge'

export interface RunnerRowProps {
  runner: Runner
  /** The guide is open for this runner, and its sign-in is not done yet. */
  signingIn: boolean
  connecting: boolean
  onConnect: () => void
  onRename: () => void
  onRevoke: () => void
}

export function RunnerRow(props: RunnerRowProps) {
  const { t, locale } = useI18n()

  const lastSeen = () => {
    if (props.runner.status === 'online') return t('runners.row.now')
    if (!props.runner.last_seen_at) return t('runners.row.never')
    return new Intl.DateTimeFormat(locale(), { dateStyle: 'medium', timeStyle: 'short' }).format(
      new Date(props.runner.last_seen_at),
    )
  }

  return (
    <li class="flex min-w-0 flex-col gap-3 p-4" data-testid="runner-row">
      <div class="flex flex-wrap items-start justify-between gap-3">
        <div class="flex min-w-0 flex-wrap items-center gap-2">
          <h3 class="m-0 text-sm font-semibold break-words text-text">{props.runner.name}</h3>
          <RunnerStatusBadge status={props.runner.status} />
        </div>
        <div class="flex flex-wrap items-center gap-2">
          <Show when={props.runner.status === 'not_paired'}>
            <Button
              variant="primary"
              size="sm"
              loading={props.connecting}
              onClick={props.onConnect}
              data-testid="runner-connect"
            >
              {t('runners.row.connect')}
            </Button>
          </Show>
          <Button
            variant="secondary"
            size="sm"
            onClick={props.onRename}
            data-testid="runner-rename"
          >
            {t('runners.row.rename')}
          </Button>
          <Button variant="danger" size="sm" onClick={props.onRevoke} data-testid="runner-revoke">
            {t('runners.row.revoke')}
          </Button>
        </div>
      </div>

      <dl class="m-0 grid gap-x-6 gap-y-2 text-sm sm:grid-cols-2 lg:grid-cols-4">
        <div class="min-w-0">
          <dt class="text-xs text-text-muted">{t('runners.row.version')}</dt>
          <dd class="m-0 text-text" data-testid="runner-version">
            {props.runner.software ?? t('runners.row.unknown')}
          </dd>
        </div>
        <div class="min-w-0">
          <dt class="text-xs text-text-muted">{t('runners.row.lastSeen')}</dt>
          <dd class="m-0 text-text" data-testid="runner-last-seen">
            {lastSeen()}
          </dd>
        </div>
        <div class="min-w-0">
          <dt class="text-xs text-text-muted">{t('runners.row.projects')}</dt>
          <dd class="m-0 text-text" data-testid="runner-projects">
            <Show when={props.runner.projects.length > 0} fallback={t('runners.row.noProjects')}>
              <ul class="m-0 flex list-none flex-wrap gap-x-3 p-0">
                <For each={props.runner.projects} keyed={(project) => project.id}>
                  {(project) => (
                    <li class="min-w-0">
                      <a
                        class="font-medium break-words text-accent-fg underline"
                        href={`/projects/${project().id}`}
                      >
                        {project().name}
                      </a>
                    </li>
                  )}
                </For>
              </ul>
            </Show>
          </dd>
        </div>
        <div class="min-w-0">
          <dt class="text-xs text-text-muted">{t('runners.row.fingerprint')}</dt>
          <dd class="m-0 font-mono break-words text-text" data-testid="runner-fingerprint">
            {props.runner.keys?.fingerprint ?? t('runners.row.unknown')}
          </dd>
        </div>
      </dl>

      {/* Only a connected runner can answer. The banner below says what to do with the others. */}
      <Show when={props.runner.status === 'online' && !props.signingIn}>
        <AgentStatusCard runnerId={props.runner.id} />
      </Show>

      {/* The guide says what to do then. Starting the runner would be the wrong step. */}
      <Show when={!(props.signingIn && props.runner.status === 'offline')}>
        <RunnerBanner runner={props.runner} />
      </Show>
    </li>
  )
}
