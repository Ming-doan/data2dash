import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { describe, expect, it } from 'vitest'
import { Logo } from './Logo'

describe('Logo', () => {
  it('names the image only when there is no wordmark', () => {
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <div>
          <Logo />
          <Logo showWordmark />
        </div>
      ),
      container,
    )

    try {
      flush()
      const images = container.querySelectorAll('img')
      expect(images[0]?.getAttribute('alt')).toBe('Data2Dash')
      expect(images[1]?.getAttribute('alt')).toBe('')
      expect(container.textContent).toBe('Data2Dash')
    } finally {
      dispose()
    }
  })
})
