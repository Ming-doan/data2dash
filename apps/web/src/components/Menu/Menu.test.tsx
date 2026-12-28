import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import { Menu } from './Menu'

describe('Menu', () => {
  it('opens menu items and invokes onSelect', async () => {
    const onRename = vi.fn()
    const onDelete = vi.fn()
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <Menu
          label="Actions"
          triggerTestId="menu-btn"
          data-testid="menu-content"
          items={[
            { id: 'rename', label: 'Rename query', shortcut: 'R', onSelect: onRename },
            { id: 'sep', type: 'separator' },
            { id: 'delete', label: 'Delete', danger: true, onSelect: onDelete },
          ]}
        />
      ),
      container,
    )

    try {
      flush()
      const trigger = container.querySelector('[data-testid="menu-btn"]') as HTMLButtonElement
      expect(trigger.getAttribute('aria-haspopup')).toBe('true')
      trigger.dispatchEvent(
        new PointerEvent('pointerdown', { bubbles: true, button: 0, pointerType: 'mouse' }),
      )
      await Promise.resolve()
      flush()

      const items = document.body.querySelectorAll('[role="menuitem"]')
      expect(items).toHaveLength(2)
      ;(items[0] as HTMLElement | undefined)?.click()
      // The action runs after the menu is closed and the focus is back.
      await vi.waitFor(() => {
        flush()
        expect(onRename).toHaveBeenCalledTimes(1)
      })
    } finally {
      dispose()
    }
  })
})
