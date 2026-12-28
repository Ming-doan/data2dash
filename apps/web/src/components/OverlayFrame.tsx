import { Dialog as KobalteDialog } from '@kobalte/core/dialog'
import type { JSX } from '@solidjs/web'
import { Show } from 'solid-js'
import IconX from '~icons/lucide/x'
import { useI18n } from '../i18n/context'
import { IconButton } from './IconButton/IconButton'

export interface OverlayFrameProps {
  title: string
  description?: string | undefined
  footer?: JSX.Element | undefined
  children: JSX.Element
}

/** Header, scrolling body and footer of a dialog or a side panel. */
export function OverlayFrame(props: OverlayFrameProps) {
  const { t } = useI18n()

  return (
    <>
      <div class="flex items-start justify-between gap-3 border-b border-border px-4 py-3">
        <div class="min-w-0">
          <KobalteDialog.Title class="m-0 text-base font-semibold text-text break-words">
            {props.title}
          </KobalteDialog.Title>
          <Show when={props.description}>
            <KobalteDialog.Description class="m-0 mt-1 text-xs text-text-muted">
              {props.description}
            </KobalteDialog.Description>
          </Show>
        </div>
        <KobalteDialog.CloseButton
          as={(closeProps: Record<string, unknown>) => (
            <IconButton
              {...closeProps}
              label={t('ui.close')}
              variant="ghost"
              size="sm"
              icon={<IconX class="size-4" aria-hidden="true" />}
            />
          )}
        />
      </div>
      <div class="min-h-0 flex-1 overflow-y-auto p-4" data-overlay-focus>
        {props.children}
      </div>
      <Show when={props.footer}>
        <div
          class="flex flex-wrap items-center justify-end gap-2 border-t border-border bg-surface px-4 py-3"
          data-overlay-focus
        >
          {props.footer}
        </div>
      </Show>
    </>
  )
}

const FOCUSABLE =
  'input:not([disabled]), textarea:not([disabled]), select:not([disabled]), button:not([disabled]), a[href], [tabindex="0"]'

/**
 * The first control of the body or the footer gets the focus. Without one, the overlay itself does,
 * so the close button does not open its tooltip.
 */
export function focusOverlayContent(event: Event, content: HTMLElement | undefined): void {
  event.preventDefault()
  const areas = content?.querySelectorAll('[data-overlay-focus]') ?? []
  for (const area of areas) {
    const control = area.querySelector<HTMLElement>(FOCUSABLE)
    if (control) {
      control.focus()
      return
    }
  }
  content?.focus()
}
