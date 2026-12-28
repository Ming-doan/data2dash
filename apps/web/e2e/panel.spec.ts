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

test('a docked side panel is part of the page', async ({ page }) => {
  await page.setViewportSize({ width: 1280, height: 800 })
  await openFixture(page, server.url, 'panel')
  const toggle = page.getByRole('button', { name: 'Queries' })
  await toggle.click()
  const panel = page.getByRole('complementary', { name: 'Saved queries' })
  await expect(panel).toBeVisible()
  await expect(page.getByRole('dialog')).toHaveCount(0)

  // Beside the page, not over it.
  const [beside, main] = await Promise.all([
    panel.boundingBox(),
    page.getByTestId('page').boundingBox(),
  ])
  expect((main?.x ?? 0) + (main?.width ?? 0)).toBeLessThanOrEqual(beside?.x ?? 0)

  const editor = page.getByRole('textbox', { name: 'Editor' })
  await editor.click()
  await page.keyboard.type('select 1')
  await expect(editor).toHaveValue('select 1')

  // The focus leaves the panel with the Tab key.
  await panel.getByRole('textbox', { name: 'Filter' }).focus()
  await page.keyboard.press('Tab')
  await expect(panel.locator(':focus')).toHaveCount(0)

  expect((await new AxeBuilder({ page }).include('aside').analyze()).violations).toEqual([])

  await panel.getByRole('button', { name: 'Close' }).focus()
  await page.keyboard.press('Enter')
  await expect(panel).toHaveCount(0)
  await expect(toggle).toBeFocused()
})

test('a docked side panel is modal on a narrow screen', async ({ page }) => {
  await page.setViewportSize({ width: 500, height: 800 })
  await openFixture(page, server.url, 'panel')
  await page.getByRole('button', { name: 'Queries' }).click()
  await expect(page.getByRole('dialog', { name: 'Saved queries' })).toBeVisible()
  await expect(page.getByRole('textbox', { name: 'Filter' })).toBeFocused()

  await page.setViewportSize({ width: 1280, height: 800 })
  await expect(page.getByRole('dialog')).toHaveCount(0)
  await expect(page.getByRole('complementary', { name: 'Saved queries' })).toBeVisible()
})
