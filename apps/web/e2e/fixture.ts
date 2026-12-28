import { expect, type Page } from '@playwright/test'

/** Opens one case of `e2e/fixtures` on the Vite dev server. */
export async function openFixture(page: Page, url: string, name: string) {
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await page.goto(`${url}/e2e/fixtures/index.html?case=${name}`)
  await expect(page.locator('#root > *').first()).toBeVisible()
  await page.evaluate(() => document.fonts.ready)
}

/** Calls a control that the case gave with `expose`. */
export async function control(page: Page, name: string) {
  await page.evaluate((key) => {
    ;(window as unknown as { fixture: Record<string, () => void> }).fixture[key]?.()
  }, name)
}
