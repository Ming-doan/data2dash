import { memoryHistory } from '@solidjs/router'
import { render } from '@solidjs/web'
import { createSignal, flush } from 'solid-js'
import { beforeEach, describe, expect, it } from 'vitest'
import { LiveSocketProvider } from '../api/wsContext'
import { I18nProvider } from '../i18n/context'
import { ThemeProvider } from '../theme/context'
import { App } from './App'
import { AppLayout } from './AppLayout'

describe('App shell', () => {
  beforeEach(() => {
    window.localStorage.clear()
    delete document.documentElement.dataset.theme
    document.documentElement.lang = 'en'
  })

  it('renders the shell, not-found route, and switches theme and language live', () => {
    const container = document.createElement('div')
    const dispose = render(
      () => <App history={memoryHistory('/does-not-exist')} autoConnectSocket={false} />,
      container,
    )

    try {
      flush()
      expect(container.querySelector('.d2d-brand')?.textContent).toContain('Data2Dash')
      expect(container.querySelector('[data-testid="not-found-page"] h1')?.textContent).toBe(
        'Page not found',
      )

      const themeSelect = container.querySelector(
        '[data-testid="theme-select"]',
      ) as HTMLSelectElement
      themeSelect.value = 'dark'
      themeSelect.dispatchEvent(new Event('change', { bubbles: true }))
      flush()
      expect(document.documentElement.dataset.theme).toBe('dark')

      const localeSelect = container.querySelector(
        '[data-testid="locale-select"]',
      ) as HTMLSelectElement
      localeSelect.value = 'vi'
      localeSelect.dispatchEvent(new Event('change', { bubbles: true }))
      flush()
      expect(container.querySelector('[data-testid="not-found-page"] h1')?.textContent).toBe(
        'Không tìm thấy trang',
      )
    } finally {
      dispose()
    }
  })

  it('renders error fallback and recovers on reset', () => {
    const container = document.createElement('div')
    const [shouldThrow, setShouldThrow] = createSignal(true)

    function MaybeThrow() {
      return (
        <>
          {(() => {
            if (shouldThrow()) {
              throw new Error('boom')
            }
            return <div data-testid="recovered">ok</div>
          })()}
        </>
      )
    }

    const dispose = render(
      () => (
        <ThemeProvider>
          <I18nProvider>
            <LiveSocketProvider autoConnect={false}>
              <AppLayout
                params={{}}
                location={{ pathname: '/', search: '', hash: '', query: {}, state: null, key: 'k' }}
                data={undefined}
              >
                <MaybeThrow />
              </AppLayout>
            </LiveSocketProvider>
          </I18nProvider>
        </ThemeProvider>
      ),
      container,
    )

    try {
      flush()
      expect(container.querySelector('[data-testid="error-page"] h1')?.textContent).toBe(
        'Something went wrong',
      )
      setShouldThrow(false)
      const retryButton = container.querySelector(
        '[data-testid="error-page"] button',
      ) as HTMLButtonElement
      retryButton.click()
      flush()
      expect(container.querySelector('[data-testid="recovered"]')?.textContent).toBe('ok')
    } finally {
      dispose()
    }
  })
})
