import { render } from '@solidjs/web'
import { createSignal, flush } from 'solid-js'
import { describe, expect, it } from 'vitest'
import { I18nProvider } from '../../i18n/context'
import { Button } from '../Button/Button'
import { Dialog } from './Dialog'

describe('Dialog', () => {
  it('opens and closes with accessible dialog role and title', async () => {
    const [open, setOpen] = createSignal(false)
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <I18nProvider>
          <Button onClick={() => setOpen(true)} data-testid="open-dlg">
            Open
          </Button>
          <Dialog
            open={open()}
            onOpenChange={setOpen}
            title="Create project"
            description="Enter a project name."
            footer={<Button onClick={() => setOpen(false)}>Cancel</Button>}
          >
            <p>Dialog body content</p>
          </Dialog>
        </I18nProvider>
      ),
      container,
    )

    try {
      flush()
      expect(document.body.querySelector('[role="dialog"]')).toBeNull()
      ;(container.querySelector('[data-testid="open-dlg"]') as HTMLButtonElement).click()
      await Promise.resolve()
      flush()

      const dialog = document.body.querySelector('[role="dialog"]')
      expect(dialog).toBeTruthy()
      expect(dialog?.textContent).toContain('Create project')
      expect(dialog?.textContent).toContain('Dialog body content')

      const closeBtn = dialog?.querySelector('[aria-label="Close"]') as HTMLButtonElement
      closeBtn.click()
      await Promise.resolve()
      flush()
      expect(document.body.querySelector('[role="dialog"]')).toBeNull()
    } finally {
      dispose()
    }
  })
})
