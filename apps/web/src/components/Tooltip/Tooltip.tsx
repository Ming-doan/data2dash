import { Tooltip as KobalteTooltip } from '@kobalte/core/tooltip'
import type { JSX } from '@solidjs/web'
import { createFocusTooltip } from './focusTooltip'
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
  const tooltip = createFocusTooltip()

  return (
    <KobalteTooltip
      open={tooltip.open()}
      onOpenChange={tooltip.setOpen}
      placement={props.placement ?? 'top'}
      openDelay={props.openDelay ?? 150}
      closeDelay={tooltip.closeDelay()}
    >
      <KobalteTooltip.Trigger
        onFocusIn={tooltip.onFocusIn}
        as={(triggerProps: Record<string, unknown>) => props.renderTrigger(triggerProps)}
      />
      <TooltipBubble>{props.content}</TooltipBubble>
    </KobalteTooltip>
  )
}
