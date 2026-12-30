import { For, Show } from 'solid-js'
import IconRotateCcw from '~icons/lucide/rotate-ccw'
import IconSquare from '~icons/lucide/square'
import IconTrash2 from '~icons/lucide/trash-2'
import { ApiRequestError, translateApiError } from '../../api/errors'
import { Badge, Button } from '../../components'
import { useI18n } from '../../i18n/context'
import type { ChatTurnDto } from './api'
import { AskUserCard } from './AskUserCard'
import { InlineResult } from './InlineResult'
import { Markdown } from './Markdown'
import { StepList } from './StepList'

export interface MessageItemProps {
  turn: ChatTurnDto
  busy?: boolean | undefined
  onCancel: (turnId: string) => void
  onRetry: (turnId: string) => void
  onAnswerAsk: (answer: string) => Promise<boolean>
  /** Why the last stop, retry or answer on this turn failed. */
  error?: unknown
}

export function MessageItem(props: MessageItemProps) {
  const { t } = useI18n()

  const isActive = () => props.turn.status === 'running' || props.turn.status === 'waiting_user'
  const canRetry = () => props.turn.status === 'failed' || props.turn.status === 'cancelled'

  return (
    <article
      class="flex flex-col gap-3 border-b border-border py-4 last:border-b-0"
      data-testid="chat-turn"
      data-turn-id={props.turn.id}
      data-turn-status={props.turn.status}
    >
      <div class="flex items-start justify-between gap-3">
        <div class="rounded-sm border border-border bg-surface-elevated px-3.5 py-2.5 text-sm text-text break-words">
          {props.turn.prompt}
        </div>
        <Show when={props.turn.status === 'queued'}>
          <div class="flex shrink-0 items-center gap-2">
            <Badge variant="neutral" data-testid="turn-queued-badge">
              {t('chat.queued')}
            </Badge>
            <Button
              size="sm"
              variant="ghost"
              onClick={() => props.onCancel(props.turn.id)}
              leadingIcon={<IconTrash2 class="size-3.5" aria-hidden="true" />}
              data-testid="turn-remove-queued"
            >
              {t('chat.removeQueued')}
            </Button>
          </div>
        </Show>
      </div>

      <Show when={props.turn.status !== 'queued'}>
        <div class="flex flex-col gap-3 pl-2">
          <StepList steps={props.turn.steps} />

          <Show when={props.turn.answer_text}>
            <Markdown text={props.turn.answer_text} />
          </Show>

          <For each={props.turn.results} keyed={(result) => result.id}>
            {(result) => <InlineResult result={result()} />}
          </For>

          <Show when={props.turn.status === 'waiting_user' && props.turn.ask_prompt}>
            {(ask) => (
              <AskUserCard
                prompt={ask()}
                disabled={props.busy}
                onAnswer={props.onAnswerAsk}
              />
            )}
          </Show>

          <Show when={props.turn.status === 'running'}>
            <div class="flex items-center justify-between gap-2 text-xs text-text-muted">
              <span data-testid="turn-running-label">{t('chat.running')}</span>
              <Button
                size="sm"
                variant="secondary"
                onClick={() => props.onCancel(props.turn.id)}
                leadingIcon={<IconSquare class="size-3" aria-hidden="true" />}
                data-testid="turn-stop-button"
              >
                {t('chat.stop')}
              </Button>
            </div>
          </Show>

          <Show when={props.turn.status === 'waiting_user'}>
            <div class="flex items-center justify-end">
              <Button
                size="sm"
                variant="secondary"
                onClick={() => props.onCancel(props.turn.id)}
                leadingIcon={<IconSquare class="size-3" aria-hidden="true" />}
                data-testid="turn-stop-button"
              >
                {t('chat.stop')}
              </Button>
            </div>
          </Show>

          <Show when={props.turn.status === 'cancelled'}>
            <div class="flex items-center justify-between gap-2 rounded-sm border border-border bg-surface px-3 py-2 text-xs text-text-muted">
              <span>{t('chat.cancelled')}</span>
              <Show when={canRetry()}>
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={props.busy}
                  onClick={() => props.onRetry(props.turn.id)}
                  leadingIcon={<IconRotateCcw class="size-3.5" aria-hidden="true" />}
                  data-testid="turn-retry-button"
                >
                  {t('chat.retry')}
                </Button>
              </Show>
            </div>
          </Show>

          <Show when={props.turn.status === 'failed'}>
            <div class="flex items-center justify-between gap-2 rounded-sm border border-status-err bg-status-err-bg px-3 py-2 text-xs text-status-err">
              <span>
                {t('chat.failed', {
                  reason: translateApiError(
                    t,
                    new ApiRequestError(500, {
                      code: props.turn.error_code ?? 'unknown',
                      message_key: `errors.${props.turn.error_code ?? 'unknown'}`,
                      details: null,
                    }),
                  ),
                })}
              </span>
              <Show when={!isActive()}>
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={props.busy}
                  onClick={() => props.onRetry(props.turn.id)}
                  leadingIcon={<IconRotateCcw class="size-3.5" aria-hidden="true" />}
                  data-testid="turn-retry-button"
                >
                  {t('chat.retry')}
                </Button>
              </Show>
            </div>
          </Show>
        </div>
      </Show>

      <Show when={props.error}>
        {(error) => (
          <p class="m-0 text-xs text-status-err" role="alert" data-testid="turn-action-error">
            {translateApiError(t, error())}
          </p>
        )}
      </Show>
    </article>
  )
}
