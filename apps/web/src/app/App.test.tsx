import { memoryHistory } from '@solidjs/router'
import { render } from '@solidjs/web'
import { createSignal, flush } from 'solid-js'
import { beforeEach, describe, expect, it } from 'vitest'
import type { WebSocketLike } from '../api/ws'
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

  it('auto-connects the live socket outside the owned render scope', async () => {
    const sockets: Array<WebSocketLike & { emitOpen: () => void }> = []
    const container = document.createElement('div')

    const dispose = render(
      () => (
        <App
          history={memoryHistory('/does-not-exist')}
          liveSocketOptions={{
            url: 'ws://example.com/ws/app',
            heartbeatTimeoutMs: 0,
            connectTimeoutMs: 0,
            createWebSocket: () => {
              let readyState = 0
              const ws: WebSocketLike & { emitOpen: () => void } = {
                get readyState() {
                  return readyState
                },
                onopen: null,
                onclose: null,
                onerror: null,
                onmessage: null,
                send: () => {},
                close: () => {
                  readyState = 3
                },
                emitOpen: () => {
                  readyState = 1
                  ws.onopen?.(new Event('open'))
                },
              }
              sockets.push(ws)
              return ws
            },
          }}
        />
      ),
      container,
    )

    try {
      await Promise.resolve()
      flush()
      expect(sockets).toHaveLength(1)
      expect(container.querySelector('[data-testid="ws-status"]')?.getAttribute('data-state')).toBe(
        'connecting',
      )

      sockets[0]?.emitOpen()
      flush()
      expect(container.querySelector('[data-testid="ws-status"]')?.getAttribute('data-state')).toBe(
        'connected',
      )
    } finally {
      dispose()
    }
  })

  it('renders the shell, back control + logo in top-left, not-found route, and switches theme and language live', async () => {
    const container = document.createElement('div')
    const dispose = render(
      () => <App history={memoryHistory('/does-not-exist')} autoConnectSocket={false} />,
      container,
    )

    try {
      flush()
      expect(container.querySelector('[data-testid="topbar-logo"]')?.textContent).toBe('Data2Dash')
      const topbarStart = container.querySelector('[data-testid="topbar-start"]')
      expect(topbarStart?.querySelector('[data-testid="topbar-back"]')).toBeTruthy()
      expect(topbarStart?.querySelector('[data-testid="topbar-logo"]')).toBeTruthy()
      expect(container.querySelector('[data-testid="not-found-page"] h1')?.textContent).toBe(
        'Page not found',
      )

      const themeTrigger = container.querySelector(
        '[data-testid="theme-select"]',
      ) as HTMLButtonElement
      themeTrigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      await Promise.resolve()
      flush()
      const darkOption = [...document.body.querySelectorAll('[role="option"]')].find((el) =>
        el.textContent?.includes('Dark'),
      ) as HTMLElement | undefined
      darkOption?.click()
      await Promise.resolve()
      flush()
      expect(document.documentElement.dataset.theme).toBe('dark')

      const localeTrigger = container.querySelector(
        '[data-testid="locale-select"]',
      ) as HTMLButtonElement
      localeTrigger.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true }))
      await Promise.resolve()
      flush()
      const viOption = [...document.body.querySelectorAll('[role="option"]')].find((el) =>
        el.textContent?.includes('Vietnamese'),
      ) as HTMLElement | undefined
      viOption?.click()
      await Promise.resolve()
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
