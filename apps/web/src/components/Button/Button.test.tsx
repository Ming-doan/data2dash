import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import { Button } from './Button'

describe('Button', () => {
  it('ignores clicks while disabled or loading and keeps a loading button focusable', () => {
    const onClick = vi.fn()
    const container = document.createElement('div')
    document.body.appendChild(container)
    const dispose = render(
      () => (
        <div>
          <Button variant="primary" onClick={onClick}>
            Save
          </Button>
          <Button disabled onClick={onClick}>
            Disabled
          </Button>
          <Button loading onClick={onClick}>
            Deleting
          </Button>
          <Button href="/home" data-testid="home-link">
            Link
          </Button>
        </div>
      ),
      container,
    )

    try {
      flush()
      const [save, disabled, loading] = container.querySelectorAll('button')
      save?.click()
      disabled?.click()
      loading?.click()
      expect(onClick).toHaveBeenCalledTimes(1)
      expect(disabled?.disabled).toBe(true)
      expect(loading?.getAttribute('aria-busy')).toBe('true')
      loading?.focus()
      expect(document.activeElement).toBe(loading)

      const link = container.querySelector('a')
      expect(link?.getAttribute('href')).toBe('/home')
      expect(link?.getAttribute('data-testid')).toBe('home-link')
    } finally {
      dispose()
      container.remove()
    }
  })
})
