import { Tooltip as KobalteTooltip } from '@kobalte/core/tooltip'
import type { JSX } from '@solidjs/web'
import { TooltipBubble } from './TooltipBubble'

export interface TooltipProps {
  content: JSX.Element
  /**
   * Renders the element that owns the tooltip. Spread the props on a focusable element, or the
   * keyboard cannot open the tooltip.
   */
  renderTrigger: (triggerProps: Record<string, unknown>) => JSX.Element
  placement?: 'top' | 'bottom' | 'left' | 'right' | undefined
  openDelay?: number | undefined
}

export function Tooltip(props: TooltipProps) {
  return (
    <KobalteTooltip
      placement={props.placement ?? 'top'}
      openDelay={props.openDelay ?? 150}
      closeDelay={0}
    >
      <KobalteTooltip.Trigger
        as={(triggerProps: Record<string, unknown>) => props.renderTrigger(triggerProps)}
      />
      <TooltipBubble>{props.content}</TooltipBubble>
    </KobalteTooltip>
  )
}
