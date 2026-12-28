import { createSignal } from 'solid-js'

/**
 * The open state of a tooltip that survives keyboard focus on a control outside the view. Kobalte
 * closes a tooltip when the page scrolls, and the browser reports the scroll that brings the
 * control into view after the focus, with the next frame. So the tooltip opens again in that
 * frame, whose animation callbacks run after its scroll events.
 */
export function createFocusTooltip() {
  const [open, setOpen] = createSignal(false)
  const onFocusIn = (event: FocusEvent) => {
    const trigger = event.currentTarget as HTMLElement
    if (!trigger.matches(':focus-visible')) return
    requestAnimationFrame(() => {
      if (document.activeElement === trigger) setOpen(true)
    })
  }
  return { open, setOpen, onFocusIn }
}
