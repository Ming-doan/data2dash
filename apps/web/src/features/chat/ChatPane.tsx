import { createEffect, createSignal, For, Show } from 'solid-js'
import IconMessageSquare from '~icons/lucide/message-square'
import IconSend from '~icons/lucide/send'
import IconSquare from '~icons/lucide/square'
import { translateApiError } from '../../api/errors'
import { Button, EmptyState, Skeleton, Textarea } from '../../components'
import { useI18n } from '../../i18n/context'
import type { RunnerAgent } from '../runners/agentApi'
import { createChatStream } from './createChatStream'
import { createVirtualTurns } from './createVirtualTurns'
import { MessageItem } from './MessageItem'
import { SetupBanner } from './SetupBanner'

export interface ChatPaneProps {
  projectId: string
  chatId: string
  hasRunner: boolean
  runnerOnline: boolean
  sourcesCount: number
  agent?: RunnerAgent | undefined
  onTitleUpdated?: (chatId: string, title: string) => void
}

export function ChatPane(props: ChatPaneProps) {
  const { t } = useI18n()
  const stream = createChatStream(
    () => props.projectId,
    () => props.chatId,
    props.onTitleUpdated,
  )
  const [draft, setDraft] = createSignal('')
  const [sendError, setSendError] = createSignal<unknown>(null)
  const [actionError, setActionError] = createSignal<{ turnId: string; error: unknown } | null>(
    null,
  )

  const turns = () => stream.detail()?.turns ?? []
  const virtual = createVirtualTurns(turns)
  // Another chat opens at its end.
  createEffect(
    () => props.chatId,
    () => virtual.follow(),
  )
  const activeTurn = () =>
    turns().find((turn) => turn.status === 'running' || turn.status === 'waiting_user')

  const submitDraft = async () => {
    const text = draft().trim()
    if (!text || stream.sending()) return
    setSendError(null)
    setDraft('')
    virtual.follow()
    try {
      await stream.send(text)
    } catch (err) {
      setDraft(text)
      setSendError(err)
    }
  }

  // Returns whether it worked, so that typed text is only thrown away after success.
  const runAction = async (turnId: string, action: () => Promise<void>) => {
    setActionError(null)
    try {
      await action()
      return true
    } catch (error) {
      setActionError({ turnId, error })
      return false
    }
  }

  const stop = (turnId: string) => void runAction(turnId, () => stream.cancel(turnId))

  const handleFormSubmit = (event: SubmitEvent) => {
    event.preventDefault()
    void submitDraft()
  }

  return (
    <div class="flex h-full min-h-0 flex-col" data-testid="chat-pane">
      <div
        class="flex-1 overflow-y-auto px-4 py-4"
        ref={virtual.attachList}
        onScroll={virtual.onScroll}
        data-testid="chat-message-list"
      >
        <Show when={stream.loading() && !stream.detail()}>
          <div class="py-4" data-testid="chat-loading">
            <span class="sr-only">{t('chat.loading')}</span>
            <Skeleton variant="text" lines={4} />
          </div>
        </Show>

        <Show when={stream.error()}>
          {(err) => (
            <div class="flex flex-col items-start gap-2 rounded-sm border border-status-err bg-status-err-bg p-4">
              <p class="m-0 text-sm text-status-err">
                {t('chat.loadError', { reason: translateApiError(t, err()) })}
              </p>
              <Button size="sm" variant="secondary" onClick={() => void stream.reload()}>
                {t('chat.retryLoad')}
              </Button>
            </div>
          )}
        </Show>

        <Show when={!stream.loading() && !stream.error()}>
          <div ref={virtual.observe} class="mx-auto flex max-w-3xl flex-col gap-4">
            <SetupBanner
              projectId={props.projectId}
              hasRunner={props.hasRunner}
              runnerOnline={props.runnerOnline}
              sourcesCount={props.sourcesCount}
              agent={props.agent}
            />

            <Show
              when={turns().length > 0}
              fallback={
                <EmptyState
                  data-testid="chat-empty-state"
                  icon={<IconMessageSquare class="size-4" />}
                  title={t('chat.emptyTitle')}
                  description={t('chat.emptyBody')}
                />
              }
            >
              <div class="flex flex-col">
                <div
                  class="[overflow-anchor:none]"
                  style={{ height: `${virtual.range().before}px` }}
                  aria-hidden="true"
                />
                <For each={virtual.visible()} keyed={(turn) => turn.id}>
                  {(turn) => (
                    <div ref={virtual.observe} data-turn-row={turn().id}>
                      <MessageItem
                        turn={turn()}
                        busy={stream.sending() || stream.retryingTurn()}
                        error={
                          actionError()?.turnId === turn().id ? actionError()?.error : undefined
                        }
                        onCancel={stop}
                        onRetry={(id) => void runAction(id, () => stream.retry(id))}
                        onAnswerAsk={(answer) => runAction(turn().id, () => stream.send(answer))}
                      />
                    </div>
                  )}
                </For>
                <div
                  class="[overflow-anchor:none]"
                  style={{ height: `${virtual.range().after}px` }}
                  aria-hidden="true"
                />
              </div>
            </Show>
          </div>
        </Show>
      </div>

      <form
        class="border-t border-border bg-surface px-4 py-3"
        onSubmit={handleFormSubmit}
        data-testid="chat-composer"
      >
        <div class="mx-auto flex max-w-3xl flex-col gap-2">
          <Show when={sendError()}>
            {(err) => (
              <p class="m-0 text-xs text-status-err" data-testid="chat-send-error">
                {translateApiError(t, err())}
              </p>
            )}
          </Show>
          <div class="flex items-end gap-2">
            <Textarea
              label={t('chat.inputLabel')}
              hideLabel
              placeholder={t('chat.inputPlaceholder')}
              rows={2}
              autoResize
              submitOnEnter
              value={draft()}
              onChange={setDraft}
              class="flex-1"
              data-testid="chat-input"
            />
            <Show when={activeTurn()}>
              {(turn) => (
                <Button
                  type="button"
                  variant="secondary"
                  onClick={() => stop(turn().id)}
                  leadingIcon={<IconSquare class="size-3.5" aria-hidden="true" />}
                  data-testid="chat-stop"
                >
                  {t('chat.stop')}
                </Button>
              )}
            </Show>
            <Button
              type="submit"
              variant="primary"
              disabled={stream.sending() || draft().trim() === ''}
              loading={stream.sending()}
              leadingIcon={<IconSend class="size-3.5" aria-hidden="true" />}
              data-testid="chat-send"
            >
              {t('chat.send')}
            </Button>
          </div>
        </div>
      </form>
    </div>
  )
}
