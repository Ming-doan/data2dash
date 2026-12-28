import { render } from '@solidjs/web'
import { describe, expect, it } from 'vitest'
import { Badge } from './Badge'

describe('Badge', () => {
  it('renders variants and optional status dot', () => {
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <div>
          <Badge variant="accent">Beta</Badge>
          <Badge variant="ok" dot data-state="connected">
            Connected
          </Badge>
          <Badge variant="err">Offline</Badge>
        </div>
      ),
      container,
    )

    try {
      const spans = container.querySelectorAll('span[class*="inline-flex"]')
      expect(spans).toHaveLength(3)
      expect(spans[0]?.className).toContain('bg-accent')
      expect(spans[0]?.className).toContain('text-accent-text')
      expect(spans[1]?.getAttribute('data-state')).toBe('connected')
    } finally {
      dispose()
    }
  })
})
