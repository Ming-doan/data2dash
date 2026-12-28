import { Dialog as KobalteDialog } from '@kobalte/core/dialog'
import type { JSX } from '@solidjs/web'
import { focusOverlayContent, OverlayFrame } from '../OverlayFrame'

export type DialogSize = 'sm' | 'md' | 'lg'

export interface DialogProps {
  open: boolean
  onOpenChange: (open: boolean) => void
  title: string
  description?: string | undefined
  size?: DialogSize | undefined
  footer?: JSX.Element | undefined
  children: JSX.Element
  'data-testid'?: string | undefined
}

const SIZE_CLASSES: Record<DialogSize, string> = {
  sm: 'max-w-sm',
  md: 'max-w-lg',
  lg: 'max-w-2xl',
}

export function Dialog(props: DialogProps) {
  let contentRef: HTMLElement | undefined

  return (
    <KobalteDialog open={props.open} onOpenChange={props.onOpenChange}>
      <KobalteDialog.Portal>
        <KobalteDialog.Overlay class="fixed inset-0 z-40 bg-overlay" />
        <div class="pointer-events-none fixed inset-0 z-40 flex items-center justify-center p-4">
          <KobalteDialog.Content
            ref={(el: HTMLElement) => {
              contentRef = el
            }}
            onOpenAutoFocus={(event: Event) => focusOverlayContent(event, contentRef)}
            data-testid={props['data-testid']}
            class={[
              'pointer-events-auto flex max-h-[85vh] w-full flex-col rounded-sm border border-border-strong bg-bg text-text',
              SIZE_CLASSES[props.size ?? 'md'],
            ]}
          >
            <OverlayFrame title={props.title} description={props.description} footer={props.footer}>
              {props.children}
            </OverlayFrame>
          </KobalteDialog.Content>
        </div>
      </KobalteDialog.Portal>
    </KobalteDialog>
  )
}
