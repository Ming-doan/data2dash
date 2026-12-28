import { render } from '@solidjs/web'
import { createSignal, flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import { I18nProvider } from '../../i18n/context'
import { Button } from '../Button/Button'
import { ScrollingTabStrip } from './ScrollingTabStrip'

describe('ScrollingTabStrip', () => {
  it('supports keyboard navigation and pins trailing action', () => {
    const onSelect = vi.fn()
    const [active, setActive] = createSignal('all')
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <I18nProvider>
          <ScrollingTabStrip
            ariaLabel="Dashboards"
            activeId={active()}
            onSelect={(id) => {
              setActive(id)
              onSelect(id)
            }}
            tabs={[
              { id: 'all', label: 'All dashboards' },
              { id: 'rev', label: 'Doanh thu theo quý' },
              { id: 'ret', label: 'Retention' },
            ]}
            trailingAction={
              <Button size="sm" variant="primary">
                New dashboard
              </Button>
            }
          />
        </I18nProvider>
      ),
      container,
    )

    try {
      flush()
      const tabs = container.querySelectorAll('[role="tab"]')
      expect(tabs).toHaveLength(3)
      expect(tabs[0]?.getAttribute('aria-selected')).toBe('true')
      tabs[0]?.dispatchEvent(new KeyboardEvent('keydown', { key: 'ArrowRight', bubbles: true }))
      flush()
      expect(onSelect).toHaveBeenCalledWith('rev')
      expect(tabs[1]?.getAttribute('aria-selected')).toBe('true')
      expect(container.textContent).toContain('New dashboard')
    } finally {
      dispose()
    }
  })
})
