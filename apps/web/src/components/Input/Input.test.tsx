import { render } from '@solidjs/web'
import { createSignal, flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import { Input } from './Input'

describe('Input', () => {
  it('supports label, error, disabled, monospace, and controlled updates', () => {
    const onChange = vi.fn()
    const [val, setVal] = createSignal('SELECT 1')
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <div>
          <Input
            label="Query name"
            value={val()}
            onChange={(next) => {
              setVal(next)
              onChange(next)
            }}
            monospace
            required
          />
          <Input label="Broken field" hideLabel error="Invalid host" disabled />
        </div>
      ),
      container,
    )

    try {
      flush()
      const inputs = container.querySelectorAll('input')
      expect(inputs).toHaveLength(2)
      expect(inputs[0]?.className).toContain('font-mono')
      expect(inputs[0]?.required).toBe(true)

      if (inputs[0]) {
        inputs[0].value = 'SELECT 2'
        inputs[0].dispatchEvent(new Event('input', { bubbles: true }))
        flush()
      }
      expect(onChange).toHaveBeenCalledWith('SELECT 2')

      expect(inputs[1]?.disabled).toBe(true)
      expect(inputs[1]?.getAttribute('aria-invalid')).toBe('true')
      expect(container.textContent).toContain('Invalid host')
    } finally {
      dispose()
    }
  })
})
