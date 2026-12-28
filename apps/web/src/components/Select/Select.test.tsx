import { render } from '@solidjs/web'
import { createSignal, flush } from 'solid-js'
import { describe, expect, it, vi } from 'vitest'
import { I18nProvider } from '../../i18n/context'
import { Select } from './Select'

describe('Select', () => {
  it('renders selected value, error state, and updates on option selection', async () => {
    const onChange = vi.fn()
    const [val, setVal] = createSignal<'postgres' | 'duckdb'>('postgres')
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <I18nProvider>
          <Select
            label="Connector"
            data-testid="connector-select"
            value={val()}
            onChange={(next) => {
              setVal(next)
              onChange(next)
            }}
            options={[
              { value: 'postgres', label: 'PostgreSQL' },
              { value: 'duckdb', label: 'DuckDB' },
            ]}
          />
          <Select
            label="Disabled select"
            disabled
            error="Pick a runner"
            options={[{ value: 'r1', label: 'Runner 1' }]}
          />
        </I18nProvider>
      ),
      container,
    )

    try {
      flush()
      const trigger = container.querySelector(
        '[data-testid="connector-select"]',
      ) as HTMLButtonElement
      expect(trigger.textContent).toContain('PostgreSQL')
      expect(container.textContent).toContain('Pick a runner')

      trigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      await Promise.resolve()
      flush()

      const options = document.body.querySelectorAll('[role="option"]')
      expect(options.length).toBe(2)
      ;(options[1] as HTMLElement | undefined)?.click()
      await Promise.resolve()
      flush()
      expect(onChange).toHaveBeenCalledWith('duckdb')
    } finally {
      dispose()
    }
  })
})
