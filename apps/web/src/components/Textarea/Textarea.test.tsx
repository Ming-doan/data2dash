import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import { Textarea } from './Textarea'

describe('Textarea', () => {
  it('renders label, rows, error, disabled, and emits onChange', () => {
    const onChange = vi.fn()
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <div>
          <Textarea label="SQL Notes" rows={3} monospace onChange={onChange} />
          <Textarea label="Disabled notes" error="Too long" disabled />
        </div>
      ),
      container,
    )

    try {
      flush()
      const areas = container.querySelectorAll('textarea')
      expect(areas).toHaveLength(2)
      expect(areas[0]?.rows).toBe(3)
      expect(areas[0]?.className).toContain('font-mono')

      if (areas[0]) {
        areas[0].value = 'Ghi chú tiếng Việt có dấu'
        areas[0].dispatchEvent(new Event('input', { bubbles: true }))
        flush()
      }
      expect(onChange).toHaveBeenCalledWith('Ghi chú tiếng Việt có dấu')

      expect(areas[1]?.disabled).toBe(true)
      expect(areas[1]?.getAttribute('aria-invalid')).toBe('true')
      expect(container.textContent).toContain('Too long')
    } finally {
      dispose()
    }
  })
})
