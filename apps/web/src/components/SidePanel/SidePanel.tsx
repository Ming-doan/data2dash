import { Dialog as KobalteDialog } from '@kobalte/core/dialog'
import type { JSX } from '@solidjs/web'
import { Show } from 'solid-js'
import { createMediaQuery } from '../mediaQuery'
import { focusOverlayContent, OverlayFrame } from '../OverlayFrame'
import { DockedPanel } from './DockedPanel'

export type SidePanelSide = 'left' | 'right'

export interface SidePanelProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  /**
   * `modal` lies over the page and holds the focus. `docked` is a part of the layout: put it in a
   * flex row beside the page, which stays usable. On a narrow screen it is modal.
   */
  mode?: 'modal' | 'docked' | undefined
  side?: SidePanelSide | undefined
  title: string
  description?: string | undefined
  footer?: JSX.Element | undefined
  children: JSX.Element
  'data-testid'?: string | undefined
}

/** Below this width there is no room for a panel beside the page. */
const ROOM_TO_DOCK = '(min-width: 768px)'

function ModalPanel(props: SidePanelProps) {
  let contentRef: HTMLElement | undefined
  const side = (): SidePanelSide => props.side ?? 'right'

  return (
    <KobalteDialog open={props.open} onOpenChange={props.onOpenChange}>
      <KobalteDialog.Portal>
        <KobalteDialog.Overlay class="fixed inset-0 z-40 bg-overlay" />
        <KobalteDialog.Content
          ref={(el: HTMLElement) => {
            contentRef = el
          }}
          onOpenAutoFocus={(event: Event) => focusOverlayContent(event, contentRef)}
          data-testid={props['data-testid']}
          data-side={side()}
          class={[
            'fixed inset-y-0 z-40 flex w-96 max-w-full flex-col bg-bg text-text',
            side() === 'right'
              ? 'right-0 border-l border-border-strong'
              : 'left-0 border-r border-border-strong',
          ]}
        >
          <OverlayFrame title={props.title} description={props.description} footer={props.footer}>
            {props.children}
          </OverlayFrame>
        </KobalteDialog.Content>
      </KobalteDialog.Portal>
    </KobalteDialog>
  )
}

export function SidePanel(props: SidePanelProps) {
  const wide = createMediaQuery(ROOM_TO_DOCK)

  return (
    <Show when={props.mode === 'docked' && wide()} fallback={<ModalPanel {...props} />}>
      <Show when={props.open}>
        <DockedPanel {...props} />
      </Show>
    </Show>
  )
}
