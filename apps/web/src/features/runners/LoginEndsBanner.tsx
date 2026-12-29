import { createEffect, createSignal, For, onSettled, Show } from 'solid-js'
import IconTriangleAlert from '~icons/lucide/triangle-alert'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { useLiveSocket } from '../../api/wsContext'
import { Button } from '../../components'
import { useI18n } from '../../i18n/context'
import { getRunnerAgent } from './agentApi'
import { formatDay } from './agentLabels'
import { CommandLine } from './CommandLine'
import { createRunnerList } from './runnerList'

interface Answer {
  /** When the sign-in ends soon. */
  endsAt?: string | undefined
  error?: unknown
}

/** Failures that say nothing new: the runner list and its settings row already show them. */
const KNOWN = new Set(['runner_offline', 'runner_outdated'])

/**
 * Warns the owner of a runner before its sign-in ends. The list has only the runners of the
 * account, so nobody else sees this. Each runner is asked once, and again when it connects.
 */
export function LoginEndsBanner() {
  const { t, locale } = useI18n()
  const socket = useLiveSocket()
  const list = createRunnerList()
  const [answers, setAnswers] = createSignal<Record<string, Answer>>({})
  // The newest question for each runner. Only its answer counts.
  const asked = new Map<string, number>()

  const ask = async (id: string) => {
    const request = (asked.get(id) ?? 0) + 1
    asked.set(id, request)
    let answer: Answer
    try {
      const agent = await getRunnerAgent(id)
      answer = { endsAt: agent.ends_soon ? (agent.login_ends_at ?? undefined) : undefined }
    } catch (error) {
      if (error instanceof ApiRequestError && KNOWN.has(error.code)) return
      answer = { error }
    }
    if (asked.get(id) === request) setAnswers((all) => ({ ...all, [id]: answer }))
  }

  createEffect(
    () =>
      (list.runners() ?? [])
        .filter((runner) => runner.status === 'online')
        .map((runner) => runner.id),
    (online) => {
      for (const id of online) if (!asked.has(id)) void ask(id)
    },
  )

  onSettled(() =>
    socket.subscribe((message) => {
      if (message.type === 'runner_status' && message.status === 'online') {
        void ask(message.runner_id)
      }
    }),
  )

  const ending = () =>
    (list.runners() ?? []).flatMap((runner) => {
      const endsAt = answers()[runner.id]?.endsAt
      return endsAt ? [{ id: runner.id, name: runner.name, endsAt }] : []
    })

  const failedIds = () =>
    (list.runners() ?? [])
      .filter((runner) => runner.status === 'online' && answers()[runner.id]?.error !== undefined)
      .map((runner) => runner.id)

  const failure = () => list.error() ?? answers()[failedIds()[0] ?? '']?.error

  const retry = () => {
    if (list.error() !== undefined) void list.reload()
    for (const id of failedIds()) void ask(id)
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
