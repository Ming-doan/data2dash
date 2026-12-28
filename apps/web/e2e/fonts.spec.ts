import { expect, test } from '@playwright/test'
import { type RunningServer, startServer } from './server'
import { signIn } from './session'

let server: RunningServer

test.beforeAll(async () => {
  server = await startServer()
})

test.afterAll(async () => {
  await server.stop()
})

for (const locale of ['en', 'vi']) {
  test(`fonts that arrive late do not move the page (${locale})`, async ({ page }) => {
    await page.route('**/fonts/**', async (route) => {
      await new Promise((resolve) => setTimeout(resolve, 600))
      await route.continue()
    })
    await page.addInitScript((storedLocale) => {
      window.localStorage.setItem('d2d.locale', storedLocale)
      const shifts = { total: 0 }
      Object.assign(window, { shifts })
      new PerformanceObserver((list) => {
        for (const entry of list.getEntries()) {
          shifts.total += (entry as PerformanceEntry & { value: number }).value
        }
      }).observe({ type: 'layout-shift', buffered: true })
    }, locale)

    // With a session the live channel connects, so only the fonts can move the page.
    await signIn(page, server.url)
    await page.goto(`${server.url}/app`)
    await expect(page.getByTestId('projects-page')).toBeVisible()
    await expect(page.getByTestId('projects-empty')).toBeVisible()
    const loaded = await page.evaluate(async () => {
      await document.fonts.ready
      await new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)))
      return [...document.fonts]
        .filter((font) => font.status === 'loaded')
        .map((font) => font.family.replaceAll('"', ''))
    })

    expect(loaded).toContain('Inter')
    const shift = await page.evaluate(
      () => (window as unknown as { shifts: { total: number } }).shifts.total,
    )
    console.log(`Layout shift with late fonts (${locale}): ${shift}`)
    expect(shift).toBeLessThan(0.01)
  })
}
