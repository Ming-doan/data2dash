import { createSignal, onSettled, Show } from 'solid-js'
import { translateApiError } from '../../api/errors'
import { useLiveSocket } from '../../api/wsContext'
import { Button, Skeleton } from '../../components'
import { useI18n } from '../../i18n/context'
import { getRunnerAgent, type RunnerAgent } from './agentApi'
import { formatDay, methodLabel, programName, stateStep } from './agentLabels'
import { CommandLine } from './CommandLine'

function Field(props: { label: string; value: string | undefined; testId: string }) {
  const { t } = useI18n()
  return (
    <div class="min-w-0">
      <dt class="text-xs text-text-muted">{props.label}</dt>
      <dd class="m-0 break-words text-text" data-testid={props.testId}>
        {props.value ?? t('runners.row.unknown')}
      </dd>
    </div>
  )
}

function Status(props: { agent: RunnerAgent }) {
  const { t, locale } = useI18n()
  const step = () => stateStep(t, props.agent)

  const endsAt = () => {
    const { login_ends_at: end, login_method: method, state } = props.agent
    if (end) return formatDay(locale(), end)
    // A plan sign-in always ends. Without its date, nothing is known.
    if (state === 'ready' && method !== 'claude-plan') return t('runners.agent.noEndDate')
    return undefined
  }

  return (
    <>
      <dl class="m-0 grid gap-x-6 gap-y-2 text-sm sm:grid-cols-2 lg:grid-cols-4">
        <Field
          label={t('runners.agent.program')}
          value={programName(props.agent.agent)}
          testId="agent-program"
        />
        <Field
          label={t('runners.agent.version')}
          value={props.agent.version ?? undefined}
          testId="agent-version"
        />
        <Field
          label={t('runners.agent.method')}
          value={methodLabel(t, props.agent.login_method)}
          testId="agent-method"
        />
        <Field label={t('runners.agent.endsAt')} value={endsAt()} testId="agent-ends-at" />
      </dl>
      <div class="flex min-w-0 flex-col gap-2 text-sm" data-testid="agent-state">
        <p class={['m-0', step().command ? 'text-status-warn' : 'text-text-muted']}>
          {step().text}
        </p>
        <Show when={step().command}>
          {(command) => <CommandLine text={command()} copyLabel={t('runners.copyCommand')} />}
        </Show>
      </div>
    </>
  )
}

/** The AI program of a connected runner and its sign-in, as the runner reports them now. */
export function AgentStatusCard(props: { runnerId: string }) {
  const { t } = useI18n()
  const socket = useLiveSocket()
  const [agent, setAgent] = createSignal<RunnerAgent | undefined>(undefined)
  const [error, setError] = createSignal<unknown>(undefined)
  // Answers can come back in another order. Only the newest one counts.
  let newest = 0

  const load = async () => {
    const request = ++newest
    setError(undefined)
    try {
      const answer = await getRunnerAgent(props.runnerId)
      if (request === newest) setAgent(answer)
    } catch (err) {
      if (request !== newest) return
      setAgent(undefined)
      setError(() => err)
    }
  }

  onSettled(() => {
    void load()
    // A runner that connects again can have a new sign-in.
    return socket.subscribe((message) => {
      if (message.type !== 'runner_status') return
      if (message.runner_id === props.runnerId && message.status === 'online') void load()
    })
  })

  return (
    <section
      class="flex min-w-0 flex-col gap-2 border-t border-border pt-3"
      data-testid="agent-card"
    >
      <h4 class="m-0 text-sm font-semibold text-text">{t('runners.agent.title')}</h4>
      <Show
        when={agent()}
        fallback={
          <Show when={error()} fallback={<Skeleton variant="text" lines={2} />}>
            {(failure) => (
              <div class="flex flex-col items-start gap-2">
                <p role="alert" class="m-0 text-sm text-status-err">
                  {t('runners.agent.loadError', { reason: translateApiError(t, failure()) })}
                </p>
                <Button
                  variant="secondary"
                  size="sm"
                  onClick={() => void load()}
                  data-testid="agent-retry"
                >
                  {t('runners.retry')}
                </Button>
              </div>
            )}
          </Show>
        }
      >
        {(found) => <Status agent={found()} />}
      </Show>
    </section>
  )
}
