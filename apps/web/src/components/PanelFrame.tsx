import type { JSX } from '@solidjs/web'
import { Show } from 'solid-js'

export interface PanelFrameProps {
  heading: JSX.Element
  description?: JSX.Element | undefined
  close: JSX.Element
  footer?: JSX.Element | undefined
  children: JSX.Element
}

export const PANEL_TITLE_CLASSES = 'm-0 text-base font-semibold text-text break-words'
export const PANEL_DESCRIPTION_CLASSES = 'm-0 mt-1 text-xs text-text-muted'

/** Header, scrolling body and footer of a dialog or a side panel. */
export function PanelFrame(props: PanelFrameProps) {
  return (
    <>
      <div class="flex items-start justify-between gap-3 border-b border-border px-4 py-3">
        <div class="min-w-0">
          {props.heading}
          {props.description}
        </div>
        {props.close}
      </div>
      <div class="min-h-0 flex-1 overflow-y-auto p-4" data-overlay-focus>
        {props.children}
      </div>
      <Show when={props.footer}>
        {(footer) => (
          <div
            class="flex flex-wrap items-center justify-end gap-2 border-t border-border bg-surface px-4 py-3"
            data-overlay-focus
          >
            {footer()}
          </div>
        )}
      </Show>
    </>
  )
}
