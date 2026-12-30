import { createSignal, For, Show } from 'solid-js'
import { Button, Input } from '../../components'
import { useI18n } from '../../i18n/context'
import type { AskPromptDto } from './api'

export interface AskUserCardProps {
  prompt: AskPromptDto
  disabled?: boolean | undefined
  onAnswer: (answer: string) => Promise<boolean>
}

export function AskUserCard(props: AskUserCardProps) {
  const { t } = useI18n()
  const [custom, setCustom] = createSignal('')

  const submitCustom = (event: SubmitEvent) => {
    event.preventDefault()
    const trimmed = custom().trim()
    if (!trimmed || props.disabled) return
    void props.onAnswer(trimmed).then((sent) => {
      if (sent) setCustom('')
    })
  }

  return (
    <div
      class="flex flex-col gap-3 rounded-sm border border-accent bg-accent-subtle p-3"
      data-testid="ask-user-card"
    >
      <p class="m-0 text-sm font-medium text-text">{props.prompt.question}</p>
      <Show when={props.prompt.options && props.prompt.options.length > 0}>
        <div class="flex flex-wrap gap-2">
          <For each={props.prompt.options ?? []}>
            {(option) => (
              <Button
                size="sm"
                variant="secondary"
                disabled={props.disabled}
                onClick={() => void props.onAnswer(option)}
                data-testid="ask-user-option"
              >
                {option}
              </Button>
            )}
          </For>
        </div>
      </Show>
      <form class="flex items-center gap-2" onSubmit={submitCustom}>
        <Input
          label={t('chat.askPlaceholder')}
          hideLabel
          placeholder={t('chat.askPlaceholder')}
          value={custom()}
          onChange={setCustom}
          disabled={props.disabled}
          class="flex-1"
          data-testid="ask-user-input"
        />
        <Button
          type="submit"
          size="sm"
          variant="primary"
          disabled={props.disabled || custom().trim() === ''}
          data-testid="ask-user-submit"
        >
          {t('chat.askSubmit')}
        </Button>
      </form>
    </div>
  )
}
