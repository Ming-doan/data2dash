import { gzipSync } from 'node:zlib'
import { expect, test } from '@playwright/test'
import { type RunningServer, startServer, startViteDevServer } from './server'
import { signIn } from './session'

const MAX_FIRST_LOAD_GZIP_BYTES = 200 * 1024

let server: RunningServer | null = null

test.afterEach(async () => {
  if (server) {
    await server.stop()
    server = null
  }
})

test('serves built shell under CSP, loads server info, excludes /dev/ui, and stays within 200 KB compressed first load', async ({
  page,
}) => {
  server = await startServer()
  await signIn(page, server.url)

  const errors: string[] = []
  page.on('pageerror', (err) => errors.push(err.message))
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(msg.text())
  })

  const jsResponses = new Map<string, Promise<Buffer>>()
  page.on('response', (res) => {
    if (res.status() !== 200) return
    const contentType = res.headers()['content-type'] ?? ''
    const url = res.url()
    if (contentType.includes('javascript') || /\.m?js(?:[?#]|$)/.test(url)) {
      jsResponses.set(url, res.body())
    }
  })

  const response = await page.goto(`${server.url}/app`)
  expect(response?.status()).toBe(200)
  expect(response?.headers()['content-security-policy']).toContain("script-src 'self'")

  await expect(page.getByTestId('projects-page')).toBeVisible()
  await expect(page.getByTestId('projects-empty')).toBeVisible()
  await expect(page.getByTestId('ws-status')).toHaveAttribute('data-state', 'connected')
  await page.waitForLoadState('networkidle')

  let totalGzipBytes = 0
  const breakdown: string[] = []
  for (const [url, bodyPromise] of jsResponses) {
    const body = await bodyPromise
    const gzipBytes = gzipSync(body, { level: 9 }).length
    totalGzipBytes += gzipBytes
    breakdown.push(`${new URL(url).pathname}: ${gzipBytes} B`)
  }
  console.log(`Browser first-load JS (${breakdown.join(', ')}): total ${totalGzipBytes} B gzipped`)
  expect(totalGzipBytes).toBeGreaterThan(0)
  expect(totalGzipBytes).toBeLessThanOrEqual(MAX_FIRST_LOAD_GZIP_BYTES)

  await page.goto(`${server.url}/dev/ui`)
  await expect(page.getByTestId('not-found-page')).toBeVisible()

  await page.goto(`${server.url}/missing/route`)
  await expect(page.getByTestId('not-found-page')).toBeVisible()
  expect(errors).toEqual([])
})

test('opens from Vite dev server with zero console or page errors', async ({ page }) => {
  server = await startViteDevServer()
  await signIn(page, server.url)

  const errors: string[] = []
  page.on('pageerror', (err) => errors.push(err.message))
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(msg.text())
  })

  await page.goto(`${server.url}/app`)
  await expect(page.getByTestId('projects-page')).toBeVisible()
  await expect(page.getByTestId('projects-empty')).toBeVisible()
  await expect(page.getByTestId('ws-status')).toHaveAttribute('data-state', 'connected')

  await page.goto(`${server.url}/missing/route`)
  await expect(page.getByTestId('not-found-page')).toBeVisible()
  expect(errors).toEqual([])
})

test('switches theme and language without reload or flash', async ({ page }) => {
  server = await startServer()
  await signIn(page, server.url)

  await page.goto(`${server.url}/app`)
  await expect(page.getByTestId('projects-page')).toBeVisible()

  await page.evaluate(() => {
    ;(window as unknown as { __sameDoc: boolean }).__sameDoc = true
  })

  await page.getByTestId('theme-select').click()
  await page.getByRole('option', { name: 'Dark' }).click()
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark')
  const darkBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor)
  expect(darkBg).toBe('rgb(10, 10, 10)')

  await page.getByTestId('locale-select').click()
  await page.getByRole('option', { name: 'Vietnamese' }).click()
  await expect(page.locator('html')).toHaveAttribute('lang', 'vi')
  await expect(page.getByTestId('projects-page').locator('h1')).toHaveText('Dự án')

  const stillSameDoc = await page.evaluate(
    () => (window as unknown as { __sameDoc?: boolean }).__sameDoc === true,
  )
  expect(stillSameDoc).toBe(true)

  // Block the app JS bundle so only index.html, CSS, and /theme.js execute before first paint.
  await page.route('**/assets/index-*.js', (route) => route.abort())
  await page.reload({ waitUntil: 'domcontentloaded' })
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark')
  const preMountDarkBg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor)
  expect(preMountDarkBg).toBe('rgb(10, 10, 10)')

  // Verify system theme with dark color scheme also applies before the app bundle runs.
  await page.emulateMedia({ colorScheme: 'dark' })
  await page.evaluate(() => {
    window.localStorage.setItem('d2d.theme', 'system')
  })
  await page.reload({ waitUntil: 'domcontentloaded' })
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark')
  const preMountSystemBg = await page.evaluate(
    () => getComputedStyle(document.body).backgroundColor,
  )
  expect(preMountSystemBg).toBe('rgb(10, 10, 10)')

  // Unblock the app bundle and verify saved preferences render in Vietnamese with dark theme.
  await page.unroute('**/assets/index-*.js')
  await page.reload()
  await expect(page.getByTestId('projects-page').locator('h1')).toHaveText('Dự án')
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark')
  await expect(page.locator('html')).toHaveAttribute('lang', 'vi')
})

test('reconnects websocket automatically after a real server restart', async ({ page }) => {
  server = await startServer()
  const port = server.port
  await signIn(page, server.url)

  await page.goto(`${server.url}/app`)
  await expect(page.getByTestId('ws-status')).toHaveAttribute('data-state', 'connected')

  await server.stop()
  server = null
  await expect(page.getByTestId('ws-status')).toHaveAttribute('data-state', 'reconnecting')

  server = await startServer({ port })
  await expect(page.getByTestId('ws-status')).toHaveAttribute('data-state', 'connected', {
    timeout: 15_000,
  })
})
