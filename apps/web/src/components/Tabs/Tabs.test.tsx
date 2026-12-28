import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import { Tabs } from './Tabs'

describe('Tabs', () => {
  it('switches panels on click and supports disabled tabs', () => {
    const onChange = vi.fn()
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <Tabs
          defaultValue="sources"
          onChange={onChange}
          items={[
            {
              value: 'sources',
              label: 'Sources',
              badge: 3,
              content: () => <div>Sources view</div>,
            },
            { value: 'query', label: 'Query', content: () => <div>Query view</div> },
            {
              value: 'locked',
              label: 'Locked',
              disabled: true,
              content: () => <div>Locked view</div>,
            },
          ]}
        />
      ),
      container,
    )

    try {
      flush()
      const tabs = container.querySelectorAll('[role="tab"]')
      expect(tabs).toHaveLength(3)
      expect(container.textContent).toContain('Sources view')
      ;(tabs[1] as HTMLElement).click()
      flush()
      expect(onChange).toHaveBeenCalledWith('query')
      expect(container.textContent).toContain('Query view')
      expect((tabs[2] as HTMLButtonElement).disabled).toBe(true)
    } finally {
      dispose()
    }
  })
})
