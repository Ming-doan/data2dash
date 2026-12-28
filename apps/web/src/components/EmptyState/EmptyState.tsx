import type { JSX } from '@solidjs/web'
import { children, Show } from 'solid-js'

export interface EmptyStateProps {
  icon?: JSX.Element | undefined
  title: string
  description?: string | undefined
  action?: JSX.Element | undefined
  secondaryAction?: JSX.Element | undefined
  class?: string | undefined
  'data-testid'?: string | undefined
}

export function EmptyState(props: EmptyStateProps) {
  // Read once, so a slot is built once.
  const action = children(() => props.action)
  const secondaryAction = children(() => props.secondaryAction)

  return (
    <div
      data-testid={props['data-testid']}
      class={[
        'flex w-full min-w-0 flex-col items-start gap-3 rounded-sm border border-border bg-surface p-6 break-words',
        props.class,
      ]}
    >
      <Show when={props.icon}>
        {(icon) => (
          <div
            class="flex size-9 items-center justify-center rounded-sm border border-border bg-bg text-accent-fg"
            aria-hidden="true"
          >
            {icon()}
          </div>
        )}
      </Show>
      <div class="flex flex-col gap-1 max-w-prose">
        <h2 class="m-0 text-sm font-semibold text-text">{props.title}</h2>
        <Show when={props.description}>
          <p class="m-0 text-sm text-text-muted">{props.description}</p>
        </Show>
      </div>
      <Show when={action() || secondaryAction()}>
        <div class="flex flex-wrap items-center gap-2 pt-1">
          {action()}
          {secondaryAction()}
        </div>
      </Show>
    </div>
  )
}
