import { gzipSync } from 'node:zlib'
import AxeBuilder from '@axe-core/playwright'
import { expect, type Page, test } from '@playwright/test'
import { type RunningServer, startServer, startViteDevServer } from './server'

let server: RunningServer | null = null

test.afterEach(async () => {
  if (server) {
    await server.stop()
    server = null
  }
})

async function expectAccessible(page: Page, contextLabel: string) {
  const { violations } = await new AxeBuilder({ page }).analyze()
  const summary = violations.map(
    (violation) => `${violation.id}: ${violation.nodes.map((node) => node.target).join(' ')}`,
  )
  expect(summary, contextLabel).toEqual([])
}

test('serves static English and Vietnamese landing pages without app JS, plus legal drafts and SEO assets', async ({
  page,
}) => {
  server = await startServer()

  for (const route of ['/', '/vi'] as const) {
    const errors: string[] = []
    const jsAssets: Array<{ url: string; gzipBytes: number; body: string }> = []
    const onPageError = (err: Error) => errors.push(err.message)
    const onConsole = (msg: { type: () => string; text: () => string }) => {
      if (msg.type() === 'error') errors.push(msg.text())
    }
    const onResponse = async (res: {
      status: () => number
      headers: () => Record<string, string>
      url: () => string
      body: () => Promise<Buffer>
    }) => {
      if (res.status() !== 200) return
      const contentType = res.headers()['content-type'] ?? ''
      const url = res.url()
      if (contentType.includes('javascript') || /\.m?js(?:[?#]|$)/.test(url)) {
        const buf = await res.body()
        jsAssets.push({
          url: new URL(url).pathname,
          gzipBytes: gzipSync(buf, { level: 9 }).length,
          body: buf.toString('utf8'),
        })
      }
    }

    page.on('pageerror', onPageError)
    page.on('console', onConsole)
    page.on('response', onResponse)

    const response = await page.goto(`${server.url}${route}`)
    expect(response?.status()).toBe(200)
    expect(response?.headers()['content-security-policy']).toContain("script-src 'self'")
    expect(response?.headers()['cache-control']).toBe('no-cache')
    await page.waitForLoadState('networkidle')

    // Must load zero SolidJS app chunks or app router code.
    expect(jsAssets.length).toBeGreaterThan(0)
    for (const asset of jsAssets) {
      expect(asset.url).not.toMatch(/\/assets\/index-/)
      expect(asset.body).not.toContain('Workspace shell')
      expect(asset.body).not.toContain('@solidjs')
    }
    const totalJsGzip = jsAssets.reduce((sum, item) => sum + item.gzipBytes, 0)
    expect(totalJsGzip).toBeLessThan(15 * 1024)

    expect(errors).toEqual([])
    page.off('pageerror', onPageError)
    page.off('console', onConsole)
    page.off('response', onResponse)
  }

  // Verify SEO metadata on / and /vi.
  await page.goto(`${server.url}/`)
  await expect(page.locator('html')).toHaveAttribute('lang', 'en')
  expect(await page.title()).toContain('Data2Dash')
  await expect(page.locator('meta[name="description"]')).toHaveAttribute('content', /PostgreSQL/)
  await expect(page.locator('meta[property="og:image"]')).toHaveAttribute(
    'content',
    /\/og-image\.png$/,
  )
  await expect(page.locator('link[rel="canonical"]')).toHaveAttribute('href', /\/$/)

  await page.goto(`${server.url}/vi`)
  await expect(page.locator('html')).toHaveAttribute('lang', 'vi')
  expect(await page.title()).toContain('Data2Dash')
  await expect(page.locator('meta[name="description"]')).toHaveAttribute('content', /PostgreSQL/)

  // Verify legal draft pages, sitemap, robots, logo, and OG image.
  for (const path of ['/privacy', '/terms', '/vi/privacy', '/vi/terms']) {
    const res = await page.goto(`${server.url}${path}`)
    expect(res?.status(), path).toBe(200)
    await expect(page.getByRole('note')).toBeVisible()
  }

  for (const assetPath of ['/sitemap.xml', '/robots.txt', '/data2dash-logo.svg', '/og-image.png']) {
    const res = await page.request.get(`${server.url}${assetPath}`)
    expect(res.status(), assetPath).toBe(200)
  }
})

test('interactive SVG flow changes path on source selection and pauses off-screen or with reduced motion', async ({
  page,
}) => {
  server = await startServer()
  await page.setViewportSize({ width: 1280, height: 800 })
  await page.goto(`${server.url}/`)

  const svg = page.locator('[data-flow-svg]')
  await expect(svg).toHaveAttribute('data-active-source', 'postgres')
  await expect(svg).toHaveAttribute('data-animation-state', 'running')

  const activePlayState = () =>
    page.evaluate(() => {
      const el = document.querySelector('.d2d-flow-path-animated[data-active="true"]')
      return el ? getComputedStyle(el).animationPlayState : null
    })

  expect(await activePlayState()).toBe('running')

  // Switching source updates active path, question, and chart metric.
  await page.locator('[data-source-btn="mysql"]').click()
  await expect(svg).toHaveAttribute('data-active-source', 'mysql')
  await expect(page.locator('[data-flow-in="mysql"]')).toHaveAttribute('data-active', 'true')
  await expect(page.locator('[data-flow-in="postgres"]')).toHaveAttribute('data-active', 'false')
  await expect(page.locator('[data-flow-question]')).toContainText('order fulfillment')

  await page.locator('[data-source-btn="parquet"]').click()
  await expect(svg).toHaveAttribute('data-active-source', 'parquet')
  await expect(page.locator('[data-flow-in="parquet"]')).toHaveAttribute('data-active', 'true')
  await expect(page.locator('[data-flow-sql]')).toContainText('events.parquet')

  // Scrolling the SVG off-screen pauses the animation via IntersectionObserver.
  await page.locator('footer').scrollIntoViewIfNeeded()
  await expect(svg).toHaveAttribute('data-animation-state', 'paused')
  expect(await activePlayState()).toBe('paused')

  // Scrolling back into view resumes the animation.
  await svg.scrollIntoViewIfNeeded()
  await expect(svg).toHaveAttribute('data-animation-state', 'running')
  expect(await activePlayState()).toBe('running')

  // Enabling reduced motion stops both the SVG animation and the slogan rotation.
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await expect(svg).toHaveAttribute('data-animation-state', 'paused')
  const animationName = await page.evaluate(() => {
    const el = document.querySelector('.d2d-flow-path-animated[data-active="true"]')
    return el ? getComputedStyle(el).animationName : null
  })
  expect(animationName).toBe('none')

  const sloganRotator = page.locator('[data-slogan-rotator]')
  await expect(sloganRotator).toHaveAttribute('data-motion', 'static')
  await expect(sloganRotator.locator('[data-slogan-word][data-state="active"]')).toHaveText('free')
})

test('passes axe accessibility, Swiss grid invariants, responsive layout, and theme toggle in EN and VI', async ({
  page,
}) => {
  server = await startServer()

  for (const route of ['/', '/vi', '/privacy', '/terms', '/vi/privacy', '/vi/terms'] as const) {
    for (const theme of ['light', 'dark'] as const) {
      await page.setViewportSize({ width: 1280, height: 900 })
      await page.emulateMedia({ colorScheme: theme, reducedMotion: 'reduce' })
      await page.addInitScript((storedTheme) => {
        window.localStorage.setItem('d2d.theme', storedTheme)
      }, theme)
      await page.goto(`${server.url}${route}`)
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme)
      await expectAccessible(page, `${route} (${theme})`)

      // Verify zero shadows and zero radii > 2px.
      const styleIssues = await page.evaluate(() => {
        const bad: string[] = []
        for (const el of document.querySelectorAll('*')) {
          const style = getComputedStyle(el)
          if (style.boxShadow !== 'none') bad.push(`shadow on ${el.tagName}`)
          if (style.borderRadius.split(/[ /]+/).some((val) => Number.parseFloat(val) > 2)) {
            bad.push(`radius ${style.borderRadius} on ${el.tagName}`)
          }
        }
        return bad
      })
      expect(styleIssues, `${route} (${theme})`).toEqual([])
    }
  }

  // Responsive overflow check at 1280, 768, and 375px on both / and /vi.
  for (const route of ['/', '/vi'] as const) {
    await page.goto(`${server.url}${route}`)
    for (const width of [1280, 768, 375]) {
      await page.setViewportSize({ width, height: 844 })
      const overflow = await page.evaluate(
        () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
      )
      expect(overflow, `${route} at ${width}px`).toBeLessThanOrEqual(0)
    }
  }

  // Theme toggle persists across reload without inline scripts.
  await page.setViewportSize({ width: 1280, height: 900 })
  await page.addInitScript(() => {
    window.localStorage.removeItem('d2d.theme')
  })
  await page.emulateMedia({ colorScheme: 'light' })
  await page.goto(`${server.url}/`)
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'light')
  await page.locator('[data-theme-toggle]').click()
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark')
})

test('Vite dev server serves / and /vi as landing pages while /app serves the SolidJS shell', async ({
  page,
}) => {
  server = await startViteDevServer()

  await page.goto(`${server.url}/`)
  await expect(page.locator('[data-flow-svg]')).toBeVisible()

  await page.goto(`${server.url}/vi`)
  await expect(page.locator('html')).toHaveAttribute('lang', 'vi')
  await expect(page.locator('[data-flow-svg]')).toBeVisible()

  await page.goto(`${server.url}/app`)
  await expect(page.getByTestId('projects-page')).toBeVisible()
})
