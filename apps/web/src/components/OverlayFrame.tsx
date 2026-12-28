import { Dialog as KobalteDialog } from '@kobalte/core/dialog'
import type { JSX } from '@solidjs/web'
import { Show } from 'solid-js'
import IconX from '~icons/lucide/x'
import { useI18n } from '../i18n/context'
import { IconButton } from './IconButton/IconButton'
import { PANEL_DESCRIPTION_CLASSES, PANEL_TITLE_CLASSES, PanelFrame } from './PanelFrame'

export interface OverlayFrameProps {
  title: string
  description?: string | undefined
  footer?: JSX.Element | undefined
  children: JSX.Element
}

/** The frame of a modal overlay, named and closed through Kobalte. */
export function OverlayFrame(props: OverlayFrameProps) {
  const { t } = useI18n()

  return (
    <PanelFrame
      heading={<KobalteDialog.Title class={PANEL_TITLE_CLASSES}>{props.title}</KobalteDialog.Title>}
      description={
        <Show when={props.description}>
          <KobalteDialog.Description class={PANEL_DESCRIPTION_CLASSES}>
            {props.description}
          </KobalteDialog.Description>
        </Show>
      }
      close={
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
      }
      footer={props.footer}
    >
      {props.children}
    </PanelFrame>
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
