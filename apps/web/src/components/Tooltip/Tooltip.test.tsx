import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { describe, expect, it } from 'vitest'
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
})
