import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, describe, expect, it } from 'vitest'
import { I18nProvider } from '../../i18n/context'
import { clearToasts, showToast, ToastRegion } from './Toast'

describe('Toast', () => {
  afterEach(() => {
    clearToasts()
  })

  it('displays toast notification in ToastRegion and dismisses on close', async () => {
    const container = document.createElement('div')
    const dispose = render(
      () => (
        <I18nProvider>
          <ToastRegion />
        </I18nProvider>
      ),
      container,
    )

    try {
      flush()
      showToast({
        title: 'Query saved',
        description: 'Version 4 stored.',
        variant: 'ok',
        persistent: true,
      })
      await Promise.resolve()
      flush()

      expect(document.body.textContent).toContain('Query saved')
      expect(document.body.textContent).toContain('Version 4 stored.')

      const close = document.body.querySelector('[aria-label="Close"]') as HTMLButtonElement | null
      close?.click()
      await Promise.resolve()
      flush()
      expect(document.body.textContent).not.toContain('Query saved')
    } finally {
      dispose()
    }
  })
})
