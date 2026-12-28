import AxeBuilder from '@axe-core/playwright'
import { expect, test } from '@playwright/test'
import { openFixture } from './fixture'
import { type RunningServer, startViteDevServer } from './server'

let server: RunningServer

test.beforeAll(async () => {
  server = await startViteDevServer()
})

test.afterAll(async () => {
  await server.stop()
})

test.beforeEach(async ({ page }) => {
  await openFixture(page, server.url, 'fields')
})

test('a select sends its value in a form and can be required', async ({ page }) => {
  await page.getByRole('button', { name: 'Send' }).click()
  await expect(page.getByTestId('sent')).toContainText('["role","b"]')

  const valid = () =>
    page.getByTestId('form').evaluate((form) => (form as HTMLFormElement).checkValidity())
  expect(await valid()).toBe(false)
  await page.getByTestId('team').click()
  await page.getByRole('option', { name: 'X' }).click()
  await expect.poll(valid).toBe(true)
  await page.getByRole('button', { name: 'Send' }).click()
  await expect(page.getByTestId('sent')).toContainText('["team","x"]')

  await page.getByTestId('form').evaluate((form) => (form as HTMLFormElement).reset())
  await expect.poll(valid).toBe(false)

  const { violations } = await new AxeBuilder({ page }).include('form').analyze()
  expect(violations.map((violation) => violation.id)).toEqual([])
})

test('a select in a form is one stop for Tab in both directions', async ({ page }) => {
  const role = page.getByRole('button', { name: /Role/ })
  const team = page.getByTestId('team')
  const send = page.getByRole('button', { name: 'Send' })
  await role.focus()
  await page.keyboard.press('Tab')
  await expect(team).toBeFocused()
  await page.keyboard.press('Tab')
  await expect(send).toBeFocused()
  await page.keyboard.press('Shift+Tab')
  await expect(team).toBeFocused()
  await page.keyboard.press('Shift+Tab')
  await expect(role).toBeFocused()
})

test('an input has a working ref, key handler, limits and id', async ({ page }) => {
  await page.getByRole('button', { name: 'Focus port' }).click()
  const port = page.getByRole('spinbutton', { name: 'Port' })
  await expect(port).toBeFocused()
  await page.keyboard.type('5432')
  await page.keyboard.press('Enter')
  await expect(page.getByTestId('committed')).toHaveText('5432')
  await expect(port).toHaveAttribute('min', '1')
  await expect(port).toHaveAttribute('max', '65535')
  await expect(port).toHaveAttribute('id', 'port')
  await expect(page.getByLabel('From')).toHaveAttribute('type', 'date')
  await expect(page.getByLabel('Code')).toHaveAttribute('maxlength', '4')
  await expect(page.getByLabel('Code')).toHaveAttribute('inputmode', 'numeric')
  await expect(page.getByRole('textbox', { name: 'Notes' })).toHaveAttribute('id', 'notes')
})

test('a button as a link takes link attributes and is safe in a new tab', async ({ page }) => {
  for (const name of ['New tab', 'Download']) {
    const link = page.getByRole('link', { name })
    await expect(link).toHaveAttribute('target', '_blank')
    await expect(link).toHaveAttribute('rel', 'noopener noreferrer')
  }
  await expect(page.getByRole('link', { name: 'Server page' })).toHaveAttribute('rel', 'external')
  const download = page.waitForEvent('download')
  await page.getByRole('link', { name: 'Get CSV' }).click()
  expect((await download).suggestedFilename()).toBe('result.csv')
})

test('open error toasts do not hide later messages', async ({ page }) => {
  for (let toast = 1; toast <= 4; toast++) {
    await page.getByRole('button', { name: `Toast ${toast}` }).click()
  }
  await expect(page.getByRole('status').filter({ hasText: 'Message 4' })).toBeVisible()
  await expect(page.getByRole('status').filter({ hasText: 'Message 4' })).toBeInViewport()
})

test('a slot is built once', async ({ page }) => {
  await expect(page.getByTestId('built')).toHaveText('2')
})

test('the error page outside the app has the back control and the logo', async ({ page }) => {
  await openFixture(page, server.url, 'app-error')
  await expect(page.getByTestId('error-page')).toBeVisible()
  await expect(page.getByTestId('topbar-back')).toBeVisible()
  const logo = await page.getByTestId('topbar-logo').boundingBox()
  expect(logo?.y).toBeLessThan(2)
  expect(logo?.x).toBeLessThan(60)
})
