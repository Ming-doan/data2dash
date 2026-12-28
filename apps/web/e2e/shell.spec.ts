import { expect, test } from '@playwright/test'
import { type RunningServer, startServer } from './server'

let server: RunningServer | null = null

test.afterEach(async () => {
  if (server) {
    await server.stop()
    server = null
  }
})

test('serves built shell under CSP, loads server info, and handles unknown routes', async ({
  page,
}) => {
  server = await startServer()

  const errors: string[] = []
  page.on('pageerror', (err) => errors.push(err.message))
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(msg.text())
  })

  const response = await page.goto(server.url)
  expect(response?.status()).toBe(200)
  expect(response?.headers()['content-security-policy']).toContain("script-src 'self'")

  await expect(page.getByTestId('home-page')).toBeVisible()
  await expect(page.getByTestId('server-status')).toContainText('data2dash')
  await expect(page.getByTestId('ws-status')).toHaveAttribute('data-state', 'connected')

  await page.goto(`${server.url}/missing/route`)
  await expect(page.getByTestId('not-found-page')).toBeVisible()
  expect(errors).toEqual([])
})

test('switches theme and language without reload or flash', async ({ page }) => {
  server = await startServer()

  // Observe every data-theme mutation before any page script runs.
  await page.addInitScript(() => {
    const observedThemes: string[] = []
    ;(window as unknown as { __observedThemes: string[] }).__observedThemes = observedThemes
    const record = () => {
      const val = document.documentElement?.dataset.theme
      if (val && observedThemes[observedThemes.length - 1] !== val) {
        observedThemes.push(val)
      }
    }
    record()
    const observer = new MutationObserver(record)
    observer.observe(document, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ['data-theme'],
    })
  })

  await page.goto(server.url)
  await expect(page.getByTestId('home-page')).toBeVisible()

  await page.evaluate(() => {
    ;(window as unknown as { __sameDoc: boolean }).__sameDoc = true
  })

  await page.getByTestId('theme-select').selectOption('dark')
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark')
  const darkBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor)
  expect(darkBg).toBe('rgb(10, 10, 10)')

  await page.getByTestId('locale-select').selectOption('vi')
  await expect(page.locator('html')).toHaveAttribute('lang', 'vi')
  await expect(page.getByTestId('home-page').locator('h1')).toHaveText('Khung ứng dụng')

  const stillSameDoc = await page.evaluate(
    () => (window as unknown as { __sameDoc?: boolean }).__sameDoc === true,
  )
  expect(stillSameDoc).toBe(true)

  // Reloading with saved dark + vi preferences must apply dark before first paint with no light flash.
  await page.reload()
  await expect(page.getByTestId('home-page').locator('h1')).toHaveText('Khung ứng dụng')
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark')
  await expect(page.locator('html')).toHaveAttribute('lang', 'vi')

  const observedThemes = await page.evaluate(
    () => (window as unknown as { __observedThemes: string[] }).__observedThemes,
  )
  expect(observedThemes).toEqual(['dark'])
})

test('reconnects websocket automatically after a real server restart', async ({ page }) => {
  server = await startServer()
  const port = server.port

  await page.goto(server.url)
  await expect(page.getByTestId('ws-status')).toHaveAttribute('data-state', 'connected')

  await server.stop()
  server = null
  await expect(page.getByTestId('ws-status')).toHaveAttribute('data-state', 'reconnecting')

  server = await startServer({ port })
  await expect(page.getByTestId('ws-status')).toHaveAttribute('data-state', 'connected', {
    timeout: 15_000,
  })
})
