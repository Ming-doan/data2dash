import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { beforeEach, describe, expect, it } from 'vitest'
import { I18nProvider, useI18n } from './context'
import { enDict } from './en'
import { viDict } from './vi'

function flattenKeys(obj: Record<string, unknown>, prefix = ''): string[] {
  const keys: string[] = []
  for (const [k, v] of Object.entries(obj)) {
    const path = prefix ? `${prefix}.${k}` : k
    if (typeof v === 'string') {
      keys.push(path)
    } else if (typeof v === 'object' && v !== null) {
      keys.push(...flattenKeys(v as Record<string, unknown>, path))
    }
  }
  return keys.sort()
}

describe('i18n', () => {
  beforeEach(() => {
    window.localStorage.clear()
    document.documentElement.lang = 'en'
  })

  it('has identical keys in en and vi', () => {
    expect(flattenKeys(viDict)).toEqual(flattenKeys(enDict))
  })

  it('switches language without reload and persists preference', () => {
    const container = document.createElement('div')
    let switchLocale: ((next: 'en' | 'vi') => void) | undefined

    function Probe() {
      const { t, locale, setLocale } = useI18n()
      switchLocale = setLocale
      return <span data-locale={locale()}>{t('shell.theme.dark')}</span>
    }

    const dispose = render(
      () => (
        <I18nProvider>
          <Probe />
        </I18nProvider>
      ),
      container,
    )

    try {
      expect(container.querySelector('span')?.textContent).toBe('Dark')
      expect(document.documentElement.lang).toBe('en')

      switchLocale?.('vi')
      flush()
      expect(container.querySelector('span')?.textContent).toBe('Tối')
      expect(document.documentElement.lang).toBe('vi')
      expect(window.localStorage.getItem('d2d.locale')).toBe('vi')
    } finally {
      dispose()
    }
  })
})
