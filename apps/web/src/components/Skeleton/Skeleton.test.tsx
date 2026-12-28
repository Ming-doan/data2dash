import { render } from '@solidjs/web'
import { describe, expect, it } from 'vitest'
import { Skeleton } from './Skeleton'

describe('Skeleton', () => {
  it('renders text lines, rect, and card skeleton placeholders', () => {
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <div>
          <Skeleton variant="text" lines={4} />
          <Skeleton variant="rect" width="120px" height="32px" />
          <Skeleton variant="card" />
        </div>
      ),
      container,
    )

    try {
      expect(container.querySelectorAll('.d2d-pulse').length).toBeGreaterThanOrEqual(8)
    } finally {
      dispose()
    }
  })
})
