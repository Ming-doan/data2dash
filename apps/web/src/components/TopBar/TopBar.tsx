import type { JSX } from '@solidjs/web'
import { Show } from 'solid-js'
import IconArrowLeft from '~icons/lucide/arrow-left'
import { IconButton } from '../IconButton/IconButton'
import { Logo } from '../Logo/Logo'

export interface TopBarBackControl {
  label: string
  href?: string | undefined
  onClick?: (() => void) | undefined
  /** There is nothing to go back to. The control keeps its place. */
  disabled?: boolean | undefined
}

export interface TopBarProps {
  /** Required, so the back control and the logo are on every screen, at the same place. */
  back: TopBarBackControl
  logoHref?: string | undefined
  wordmark?: string | undefined
  nav?: JSX.Element | undefined
  actions?: JSX.Element | undefined
  class?: string | undefined
}

export function TopBar(props: TopBarProps) {
  return (
    <header
      class={[
        'flex w-full min-w-0 flex-wrap items-stretch justify-between border-b border-border bg-bg',
        props.class,
      ]}
      data-testid="topbar"
    >
      <div class="flex min-w-0 items-stretch" data-testid="topbar-start">
        <div class="flex items-center border-r border-border px-2.5">
          <IconButton
            label={props.back.label}
            href={props.back.href}
            disabled={props.back.disabled}
            onClick={() => props.back.onClick?.()}
            variant="ghost"
            size="sm"
            tooltipPlacement="bottom"
            icon={<IconArrowLeft class="size-4" aria-hidden="true" />}
            data-testid="topbar-back"
          />
        </div>
        <a
          href={props.logoHref ?? '/'}
          class="inline-flex min-h-12 items-center border-r border-border px-4 text-text no-underline -outline-offset-2"
          data-testid="topbar-logo"
        >
          <Logo showWordmark wordmark={props.wordmark} />
        </a>
        <Show when={props.nav}>
          <div class="flex items-center px-4">{props.nav}</div>
        </Show>
      </div>
      <Show when={props.actions}>
        <div class="flex flex-wrap items-center gap-2 px-3 py-2">{props.actions}</div>
      </Show>
    </header>
  )
}
