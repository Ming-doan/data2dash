import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { Button } from '../Button/Button'
import { Tooltip } from './Tooltip'

describe('Tooltip', () => {
  it('opens when the trigger gets the keyboard focus and describes it', async () => {
    const container = document.createElement('div')
    document.body.appendChild(container)
    const dispose = render(
      () => (
        <Tooltip
          content="Tooltip help"
          openDelay={0}
          renderTrigger={(triggerProps) => <Button {...triggerProps}>Trigger</Button>}
        />
      ),
      container,
    )

    try {
      flush()
      const button = container.querySelector('button')
      button?.focus()
      await new Promise((resolve) => setTimeout(resolve, 0))
      flush()
      const tooltip = document.body.querySelector('[role="tooltip"]')
      expect(tooltip?.textContent).toBe('Tooltip help')
      expect(button?.getAttribute('aria-describedby')).toBe(tooltip?.id)
    } finally {
      dispose()
      container.remove()
    }
  })

  describe('when the pointer leaves', () => {
    const tooltip = () => document.body.querySelector('[role="tooltip"]')
    const settle = async () => {
      await new Promise((resolve) => setTimeout(resolve, 30))
      flush()
    }
    const pointer = (type: string, target: EventTarget) =>
      target.dispatchEvent(
        new PointerEvent(type, {
          pointerType: 'mouse',
          bubbles: type === 'pointermove',
          clientX: 500,
          clientY: 500,
        }),
      )

    let button: HTMLButtonElement
    let cleanUp: () => void

    beforeEach(() => {
      const container = document.createElement('div')
      document.body.appendChild(container)
      const dispose = render(
        () => (
          <Tooltip
            content="Tooltip help"
            openDelay={0}
            renderTrigger={(triggerProps) => <Button {...triggerProps}>Trigger</Button>}
          />
        ),
        container,
      )
      flush()
      button = container.querySelector('button') as HTMLButtonElement
      cleanUp = () => {
        dispose()
        container.remove()
      }
    })

    afterEach(() => cleanUp())

    it('closes a tooltip that the pointer opened', async () => {
      pointer('pointerenter', button)
      await settle()
      expect(tooltip()).not.toBeNull()

      pointer('pointerleave', button)
      await settle()
      expect(tooltip()).toBeNull()
    })

    it.each([
      ['blur', () => button.blur()],
      [
        'Escape',
        () => button.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true })),
      ],
    ])('stays while the trigger has the keyboard focus, until %s', async (_name, close) => {
      pointer('pointerenter', button)
      button.focus()
      await settle()

      pointer('pointerleave', button)
      await settle()
      expect(tooltip()?.textContent).toBe('Tooltip help')

      pointer('pointermove', document.body)
      await settle()
      expect(tooltip()?.textContent).toBe('Tooltip help')

      close()
      await settle()
      expect(tooltip()).toBeNull()
    })
  })
})
