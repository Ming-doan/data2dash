import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { beforeEach, describe, expect, it } from 'vitest'
import { type ThemePreference, ThemeProvider, useTheme } from './context'
import { resolveTheme } from './storage'

describe('theme', () => {
  beforeEach(() => {
    window.localStorage.clear()
    delete document.documentElement.dataset.theme
    document.documentElement.style.colorScheme = ''
  })

  it('resolves explicit and system preferences', () => {
    expect(resolveTheme('light', 'dark')).toBe('light')
    expect(resolveTheme('dark', 'light')).toBe('dark')
    expect(resolveTheme('system', 'dark')).toBe('dark')
    expect(resolveTheme('system', 'light')).toBe('light')
  })

  it('applies theme changes immediately and persists to localStorage', () => {
    const container = document.createElement('div')
    let updateTheme: ((next: ThemePreference) => void) | undefined

    function Probe() {
      const { theme, resolvedTheme, setTheme } = useTheme()
      updateTheme = setTheme
      return <span data-pref={theme()}>{resolvedTheme()}</span>
    }

    const dispose = render(
      () => (
        <ThemeProvider>
          <Probe />
        </ThemeProvider>
      ),
      container,
    )

    try {
      updateTheme?.('dark')
      flush()
      expect(document.documentElement.dataset.theme).toBe('dark')
      expect(document.documentElement.style.colorScheme).toBe('dark')
      expect(window.localStorage.getItem('d2d.theme')).toBe('dark')

      updateTheme?.('light')
      flush()
      expect(document.documentElement.dataset.theme).toBe('light')
      expect(document.documentElement.style.colorScheme).toBe('light')
      expect(window.localStorage.getItem('d2d.theme')).toBe('light')
    } finally {
      dispose()
    }
  })
})
