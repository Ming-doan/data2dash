import { createUniqueId, onCleanup, Show, untrack } from 'solid-js'
import IconX from '~icons/lucide/x'
import { useI18n } from '../../i18n/context'
import { IconButton } from '../IconButton/IconButton'
import { PANEL_DESCRIPTION_CLASSES, PANEL_TITLE_CLASSES, PanelFrame } from '../PanelFrame'
import type { SidePanelProps } from './SidePanel'

/** An open side panel as a part of the layout: no overlay and no focus trap. */
export function DockedPanel(props: SidePanelProps) {
  const { t } = useI18n()
  const headingId = createUniqueId()
  let panel: HTMLElement | undefined

  // The control that opened the panel gets the focus back, if the panel closes while it has it.
  const opener = untrack(() => document.activeElement as HTMLElement | null)
  onCleanup(() => {
    if (panel?.contains(document.activeElement)) opener?.focus()
  })

  return (
    <aside
      ref={(el) => {
        panel = el
      }}
      aria-labelledby={headingId}
      data-testid={props['data-testid']}
      data-side={props.side ?? 'right'}
      class={[
        'flex min-h-0 w-80 shrink-0 flex-col bg-bg text-text',
        props.side === 'left' ? 'border-r border-border' : 'border-l border-border',
      ]}
    >
      <PanelFrame
        heading={
          <h2 id={headingId} class={PANEL_TITLE_CLASSES}>
            {props.title}
          </h2>
        }
        description={
          <Show when={props.description}>
            <p class={PANEL_DESCRIPTION_CLASSES}>{props.description}</p>
          </Show>
        }
        close={
          <IconButton
            label={t('ui.close')}
            variant="ghost"
            size="sm"
            onClick={() => props.onOpenChange(false)}
            icon={<IconX class="size-4" aria-hidden="true" />}
          />
        }
        footer={props.footer}
      >
        {props.children}
      </PanelFrame>
    </aside>
  )
}
