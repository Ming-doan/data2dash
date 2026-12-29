import { createSignal } from 'solid-js'

/** The longest delay that a browser timer takes, about 24 days. */
const NEVER_MS = 2 ** 31 - 1

/**
 * The open state of a tooltip that stays while its control has the keyboard focus.
 *
 * Kobalte closes a tooltip when the page scrolls, and the browser reports the scroll that brings
 * the control into view after the focus, with the next frame. So the tooltip opens again in that
 * frame, whose animation callbacks run after its scroll events.
 *
 * Kobalte also closes it when the pointer leaves the control, which happens without a move of the
 * mouse when the layout changes below it. Only that way of closing waits for `closeDelay`. Blur,
 * Escape, a click and a scroll close at once.
 */
export function createFocusTooltip() {
  const [open, setOpen] = createSignal(false)
  let trigger: HTMLElement | undefined
  const hasKeyboardFocus = () =>
    trigger !== undefined && document.activeElement === trigger && trigger.matches(':focus-visible')

  const onFocusIn = (event: FocusEvent) => {
    trigger = event.currentTarget as HTMLElement
    if (!hasKeyboardFocus()) return
    requestAnimationFrame(() => {
      if (document.activeElement === trigger) setOpen(true)
    })
  }
  const closeDelay = () => (hasKeyboardFocus() ? NEVER_MS : 0)
  return { open, setOpen, onFocusIn, closeDelay }
}
