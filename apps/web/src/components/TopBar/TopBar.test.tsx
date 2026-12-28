import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import { TopBar } from './TopBar'

describe('TopBar', () => {
  it('places the back control and logo together in the top-left corner', () => {
    const onBack = vi.fn()
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <TopBar
          back={{ label: 'Back to projects', onClick: onBack }}
          wordmark="Data2Dash"
          actions={<span>Controls</span>}
        />
      ),
      container,
    )

    try {
      flush()
      const start = container.querySelector('[data-testid="topbar-start"]')
      const back = container.querySelector('[data-testid="topbar-back"]') as HTMLButtonElement
      const logo = container.querySelector('[data-testid="topbar-logo"]')
      expect(start?.contains(back)).toBe(true)
      expect(start?.contains(logo)).toBe(true)
      expect(start?.querySelector('button, a')).toBe(back)
      back.click()
      expect(onBack).toHaveBeenCalledTimes(1)
    } finally {
      dispose()
    }
  })
})
