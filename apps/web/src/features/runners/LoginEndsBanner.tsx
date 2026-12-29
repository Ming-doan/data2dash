import { createEffect, For, Show } from 'solid-js'
import IconTriangleAlert from '~icons/lucide/triangle-alert'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { Button } from '../../components'
import { useI18n } from '../../i18n/context'
import { formatDay } from './agentLabels'
import { useAgentStore } from './agentStore'
import { CommandLine } from './CommandLine'
import { createRunnerList } from './runnerList'

/** Failures that say nothing new: the runner list and its settings row already show them. */
const KNOWN = new Set(['runner_offline', 'runner_outdated'])

const isNews = (error: unknown) =>
  error !== undefined && !(error instanceof ApiRequestError && KNOWN.has(error.code))

/**
 * Warns the owner of a runner before its sign-in ends. The list has only the runners of the
 * account, so nobody else sees this. It asks about and shows the connected ones only.
 */
export function LoginEndsBanner() {
  const { t, locale } = useI18n()
  const list = createRunnerList()
  const store = useAgentStore()

  const connected = () => (list.runners() ?? []).filter((runner) => runner.status === 'online')

  createEffect(
    () => list.runners() ?? [],
    (runners) => {
      // Also covers a runner that left while the socket was away.
      for (const runner of runners) {
        if (runner.status === 'online') store.ensure(runner.id)
        else store.forget(runner.id)
      }
    },
  )

  const ending = () =>
    connected().flatMap((runner) => {
      const agent = store.entry(runner.id)?.agent
      const endsAt = agent?.ends_soon ? agent.login_ends_at : undefined
      return endsAt ? [{ id: runner.id, name: runner.name, endsAt }] : []
    })

  const failed = () => connected().filter((runner) => isNews(store.entry(runner.id)?.error))

  const failure = () => list.error() ?? store.entry(failed()[0]?.id ?? '')?.error

  const retry = () => {
    if (list.error() !== undefined) void list.reload()
    for (const runner of failed()) store.refresh(runner.id)
  }

  return (
    <>
      <For each={ending()} keyed={(item) => item.id}>
        {(item) => (
          <div
            role="status"
            class="flex items-start gap-2.5 border-b border-status-warn bg-status-warn-bg px-4 py-3 text-sm text-text"
            data-testid="login-ends-banner"
          >
            <IconTriangleAlert class="mt-0.5 size-4 shrink-0 text-status-warn" aria-hidden="true" />
            <div class="flex min-w-0 flex-1 flex-col gap-2">
              <p class="m-0 font-semibold break-words">{item().name}</p>
              <p class="m-0">
                {t('runners.loginEnds.text', { date: formatDay(locale(), item().endsAt) })}
              </p>
              <CommandLine text="data2dash login" copyLabel={t('runners.copyCommand')} />
            </div>
          </div>
        )}
      </For>
      <Show when={failure()}>
        {(error) => (
          <div
            class="flex flex-wrap items-center gap-3 border-b border-border bg-status-err-bg px-4 py-2"
            data-testid="login-ends-error"
          >
            <p role="alert" class="m-0 text-sm text-status-err">
              {t('runners.loginEnds.loadError', { reason: translateApiError(t, error()) })}
            </p>
            <Button variant="secondary" size="sm" onClick={retry} data-testid="login-ends-retry">
              {t('runners.retry')}
            </Button>
          </div>
        )}
      </Show>
    </>
  )
}
