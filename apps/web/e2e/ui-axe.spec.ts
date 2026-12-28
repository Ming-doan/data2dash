import AxeBuilder from '@axe-core/playwright'
import { expect, type Locator, type Page, test } from '@playwright/test'
import { type RunningServer, startViteDevServer } from './server'
import { signIn } from './session'
import { openDevUi, screenshot } from './uiPage'

let server: RunningServer

test.beforeAll(async () => {
  server = await startViteDevServer()
})

test.afterAll(async () => {
  await server.stop()
})

/**
 * Checks the page, or with `popup` only the open popup. While a modal popup is open the rest of the
 * page is inert, and it was checked before.
 */
async function expectAccessible(page: Page, state: string, popup?: string) {
  const builder = new AxeBuilder({ page })
  if (popup) builder.include(popup)
  const { violations } = await builder.analyze()
  const summary = violations.map(
    (violation) => `${violation.id}: ${violation.nodes.map((node) => node.target).join(' ')}`,
  )
  expect(summary, state).toEqual([])
}

/** Opens a popup, checks it, and closes it with Escape. */
async function checkPopup(
  page: Page,
  name: string,
  open: () => Promise<void>,
  role: 'listbox' | 'menu' | 'dialog' | 'tooltip',
) {
  await open()
  await expect(page.getByRole(role)).toBeVisible()
  await expectAccessible(page, name, `[role="${role}"]`)
  await screenshot(page, name)
  await page.keyboard.press('Escape')
  await expect(page.getByRole(role)).toHaveCount(0)
}

for (const theme of ['light', 'dark'] as const) {
  test(`every component and state passes axe in the ${theme} theme`, async ({ page }) => {
    const errors: string[] = []
    page.on('pageerror', (error) => errors.push(error.message))
    page.on('console', (message) => {
      if (message.type() === 'error' || message.type() === 'warning') errors.push(message.text())
    })
    await page.setViewportSize({ width: 1280, height: 900 })
    await signIn(page, server.url)
    await openDevUi(page, server.url, { theme })

    await expectAccessible(page, `${theme} page`)
    await screenshot(page, `dev-ui-${theme}`, true)

    const styles = await page.evaluate(() => {
      const bad: string[] = []
      for (const element of document.querySelectorAll('*')) {
        const style = getComputedStyle(element)
        if (style.boxShadow !== 'none') bad.push(`shadow on ${element.outerHTML.slice(0, 80)}`)
        if (style.borderRadius.split(/[ /]+/).some((value) => Number.parseFloat(value) > 2)) {
          bad.push(`radius ${style.borderRadius} on ${element.outerHTML.slice(0, 80)}`)
        }
      }
      return bad
    })
    expect(styles).toEqual([])

    await checkPopup(
      page,
      `${theme}-select`,
      () => page.getByTestId('dev-select').click(),
      'listbox',
    )
    await checkPopup(
      page,
      `${theme}-menu`,
      () => page.getByTestId('dev-menu-trigger').click(),
      'menu',
    )
    await checkPopup(
      page,
      `${theme}-dialog`,
      () => page.getByTestId('dev-dialog-trigger').click(),
      'dialog',
    )
    await checkPopup(
      page,
      `${theme}-panel-right`,
      () => page.getByTestId('dev-right-panel-trigger').click(),
      'dialog',
    )
    await checkPopup(
      page,
      `${theme}-panel-left`,
      () => page.getByTestId('dev-left-panel-trigger').click(),
      'dialog',
    )
    await page.getByTestId('dev-docked-panel-trigger').click()
    const docked = page.getByRole('complementary')
    await expect(docked).toBeVisible()
    await expectAccessible(page, `${theme} docked panel`, 'aside')
    await docked.scrollIntoViewIfNeeded()
    await screenshot(page, `${theme}-panel-docked`)
    await page.getByTestId('dev-docked-panel-trigger').click()
    await expect(docked).toHaveCount(0)

    await checkPopup(
      page,
      `${theme}-tooltip`,
      () => page.getByTestId('dev-tooltip-trigger').hover(),
      'tooltip',
    )

    for (const variant of ['info', 'ok', 'warn', 'err']) {
      await page.getByTestId(`dev-toast-${variant}`).click()
    }
    await expect(page.getByRole('region').getByRole('status')).toHaveCount(4)
    await expectAccessible(page, `${theme} toasts`, '[role="region"]')
    await screenshot(page, `${theme}-toasts`)

    expect(errors).toEqual([])
  })

  test(`the shell pages pass axe in the ${theme} theme`, async ({ page }) => {
    await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: theme })
    await signIn(page, server.url)
    await page.goto(`${server.url}/app`)
    await expect(page.getByTestId('projects-empty')).toBeVisible()
    await expectAccessible(page, `${theme} home`)
    await screenshot(page, `home-${theme}`)

    await page.goto(`${server.url}/missing/route`)
    await expect(page.getByTestId('not-found-page')).toBeVisible()
    await expectAccessible(page, `${theme} not found`)
  })
}

test('page headings start where the text of the cells starts', async ({ page }) => {
  await signIn(page, server.url)
  const left = async (locator: Locator) => (await locator.boundingBox())?.x
  await page.goto(`${server.url}/app`)
  await expect(page.getByTestId('projects-empty')).toBeVisible()
  expect(await left(page.getByRole('heading', { level: 1 }))).toBe(
    await left(page.getByTestId('projects-empty')),
  )

  await openDevUi(page, server.url)
  const cell = page.getByRole('heading', { level: 3 }).first()
  expect(await left(page.getByRole('heading', { level: 1 }))).toBe(await left(cell))
})

test('Vietnamese texts pass axe and nothing is wider than the page', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 900 })
  await signIn(page, server.url)
  await openDevUi(page, server.url, { locale: 'vi' })
  await expect(page.locator('html')).toHaveAttribute('lang', 'vi')
  await expectAccessible(page, 'Vietnamese page')
  await screenshot(page, 'dev-ui-vi', true)

  for (const width of [1280, 768, 375]) {
    await page.setViewportSize({ width, height: 900 })
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    )
    expect(overflow, `width ${width}`).toBeLessThanOrEqual(0)
  }
  await screenshot(page, 'dev-ui-vi-375', true)
})
