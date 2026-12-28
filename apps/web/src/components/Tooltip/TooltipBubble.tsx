import { Tooltip as KobalteTooltip } from '@kobalte/core/tooltip'
import type { JSX } from '@solidjs/web'

export function TooltipBubble(props: { children: JSX.Element }) {
  return (
    <KobalteTooltip.Portal>
      <KobalteTooltip.Content class="z-50 max-w-xs rounded-sm border border-border-strong bg-surface-elevated px-2 py-1 text-xs font-medium text-text break-words">
        {props.children}
      </KobalteTooltip.Content>
    </KobalteTooltip.Portal>
  )
}
