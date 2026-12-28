import { render } from '@solidjs/web'
import { createSignal, flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import { Checkbox } from './Checkbox'

describe('Checkbox', () => {
  it('toggles checked state and renders indeterminate, error, and disabled states', () => {
    const onChange = vi.fn()
    const [checked, setChecked] = createSignal(false)
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <div>
          <Checkbox
            label="Read-only connection"
            data-testid="cb-main"
            checked={checked()}
            onChange={(next) => {
              setChecked(next)
              onChange(next)
            }}
          />
          <Checkbox label="Partial selection" indeterminate />
          <Checkbox label="Required consent" error="Must accept" disabled />
        </div>
      ),
      container,
    )

    try {
      document.body.appendChild(container)
      flush()
      const main = container.querySelector('[data-testid="cb-main"]') as HTMLInputElement
      expect(main.checked).toBe(false)
      main.click()
      flush()
      expect(onChange).toHaveBeenCalledWith(true)
      expect(main.checked).toBe(true)

      const inputs = container.querySelectorAll('input[type="checkbox"]')
      expect((inputs[2] as HTMLInputElement | undefined)?.disabled).toBe(true)
      expect(container.textContent).toContain('Must accept')
    } finally {
      dispose()
      container.remove()
    }
  })
})
