import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import IconPlus from '~icons/lucide/plus'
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

  it('shows a tooltip on focus and still opens the menu when iconOnly is set', async () => {
    const onSelect = vi.fn()
    const container = document.createElement('div')
    document.body.appendChild(container)
    const dispose = render(
      () => (
        <Menu
          iconOnly
          icon={<IconPlus />}
          label="Switch project"
          tooltipPlacement="right"
          triggerTestId="icon-menu-btn"
          data-testid="icon-menu-content"
          items={[{ id: 'one', label: 'Project One', onSelect }]}
        />
      ),
      container,
    )

    try {
      flush()
      const trigger = container.querySelector('[data-testid="icon-menu-btn"]') as HTMLButtonElement
      vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout'] })
      try {
        trigger.focus()
        await vi.advanceTimersByTimeAsync(200)
        flush()
        const tooltip = document.body.querySelector('[role="tooltip"]')
        expect(tooltip?.textContent).toBe('Switch project')

        trigger.dispatchEvent(
          new PointerEvent('pointerdown', { bubbles: true, button: 0, pointerType: 'mouse' }),
        )
        await Promise.resolve()
        flush()
        const item = document.body.querySelector('[role="menuitem"]') as HTMLElement | null
        expect(item?.textContent).toContain('Project One')
        item?.click()
        await vi.advanceTimersByTimeAsync(2000)
      } finally {
        vi.useRealTimers()
      }
      await vi.waitFor(() => {
        flush()
        expect(onSelect).toHaveBeenCalledTimes(1)
      })
    } finally {
      dispose()
      container.remove()
    }
  })
})
