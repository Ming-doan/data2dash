import { render } from '@solidjs/web'
import { createSignal, flush } from 'solid-js'
import { describe, expect, it } from 'vitest'
import { I18nProvider } from '../../i18n/context'
import { Button } from '../Button/Button'
import { SidePanel } from './SidePanel'

describe('SidePanel', () => {
  it('opens on the requested side and closes cleanly', async () => {
    const [open, setOpen] = createSignal(false)
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <I18nProvider>
          <Button onClick={() => setOpen(true)} data-testid="open-panel">
            Inspect
          </Button>
          <SidePanel
            open={open()}
            onOpenChange={setOpen}
            side="right"
            title="Query inspector"
            data-testid="panel-content"
          >
            <p>Saved queries list</p>
          </SidePanel>
        </I18nProvider>
      ),
      container,
    )

    try {
      flush()
      expect(document.body.querySelector('[data-testid="panel-content"]')).toBeNull()
      ;(container.querySelector('[data-testid="open-panel"]') as HTMLButtonElement).click()
      await Promise.resolve()
      flush()

      const panel = document.body.querySelector('[data-testid="panel-content"]')
      expect(panel).toBeTruthy()
      expect(panel?.getAttribute('data-side')).toBe('right')
      expect(panel?.textContent).toContain('Query inspector')

      const closeBtn = panel?.querySelector('[aria-label="Close"]') as HTMLButtonElement
      closeBtn.click()
      await Promise.resolve()
      flush()
      expect(open()).toBe(false)
      expect(document.body.querySelector('[data-testid="panel-content"]')).toBeNull()
    } finally {
      dispose()
    }
  })
})
