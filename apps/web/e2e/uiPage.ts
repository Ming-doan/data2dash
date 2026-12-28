import { mkdirSync } from 'node:fs'
import { join } from 'node:path'
import { expect, type Page } from '@playwright/test'

export async function openDevUi(
  page: Page,
  url: string,
  { theme = 'light', locale = 'en' }: { theme?: 'light' | 'dark'; locale?: 'en' | 'vi' } = {},
) {
  await page.addInitScript(
    ([storedTheme, storedLocale]) => {
      window.localStorage.setItem('d2d.theme', storedTheme as string)
      window.localStorage.setItem('d2d.locale', storedLocale as string)
    },
    [theme, locale],
  )
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await page.goto(`${url}/dev/ui`)
  await expect(page.getByTestId('dev-ui-page')).toBeVisible()
  await expect(page.locator('html')).toHaveAttribute('data-theme', theme)
  await page.evaluate(() => document.fonts.ready)
}

/** Saves a picture for a person to look at, when `D2D_SCREENSHOT_DIR` is set. */
export async function screenshot(page: Page, name: string, fullPage = false) {
  const dir = process.env.D2D_SCREENSHOT_DIR
  if (!dir) return
  mkdirSync(dir, { recursive: true })
  await page.screenshot({ path: join(dir, `${name}.png`), fullPage })
}
