import type { JSX } from '@solidjs/web'
import { Show } from 'solid-js'

export type BadgeVariant = 'neutral' | 'accent' | 'ok' | 'warn' | 'err' | 'info'

export interface BadgeProps {
  variant?: BadgeVariant | undefined
  dot?: boolean | undefined
  icon?: JSX.Element | undefined
  children: JSX.Element
  class?: string | undefined
  'data-testid'?: string | undefined
  'data-state'?: string | undefined
}

const VARIANT_CLASSES: Record<BadgeVariant, string> = {
  neutral: 'bg-surface text-text border-border',
  accent: 'bg-accent text-accent-text border-accent font-semibold',
  ok: 'bg-status-ok-bg text-status-ok border-border',
  warn: 'bg-status-warn-bg text-status-warn border-border',
  err: 'bg-status-err-bg text-status-err border-border',
  info: 'bg-status-info-bg text-status-info border-border',
}

const DOT_CLASSES: Record<BadgeVariant, string> = {
  neutral: 'bg-text-muted',
  accent: 'bg-accent-text',
  ok: 'bg-status-ok',
  warn: 'bg-status-warn',
  err: 'bg-status-err',
  info: 'bg-status-info',
}

export function Badge(props: BadgeProps) {
  const variant = (): BadgeVariant => props.variant ?? 'neutral'

  return (
    <span
      data-testid={props['data-testid']}
      data-state={props['data-state']}
      class={[
        'inline-flex max-w-full items-center gap-1.5 whitespace-nowrap rounded-sm border px-2 py-0.5 text-xs font-medium',
        VARIANT_CLASSES[variant()],
        props.class,
      ]}
    >
      <Show when={props.dot}>
        <span
          class={['size-1.5 shrink-0 rounded-none', DOT_CLASSES[variant()]]}
          aria-hidden="true"
        />
      </Show>
      <Show when={props.icon}>
        {(icon) => (
          <span class="inline-flex shrink-0 items-center" aria-hidden="true">
            {icon()}
          </span>
        )}
      </Show>
      <span class="truncate">{props.children}</span>
    </span>
  )
}
