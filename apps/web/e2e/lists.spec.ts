import { expect, type Locator, type Page, test } from '@playwright/test'
import { control, openFixture } from './fixture'
import { type RunningServer, startViteDevServer } from './server'

let server: RunningServer

test.beforeAll(async () => {
  server = await startViteDevServer()
})

test.afterAll(async () => {
  await server.stop()
})

test.beforeEach(async ({ page }) => {
  await openFixture(page, server.url, 'lists')
})

/** The focused element is the same one before and after the data is built again. */
async function refreshKeeps(page: Page, focused: Locator) {
  await expect(focused).toBeFocused()
  const element = await focused.elementHandle()
  await control(page, 'refresh')
  await expect(focused).toBeFocused()
  expect(await element?.evaluate((node) => node === document.activeElement)).toBe(true)
}

test('tab strip keeps the focus and the arrow keys', async ({ page }) => {
  const strip = page.getByTestId('strip')
  await strip.getByRole('tab', { name: /one/ }).focus()
  await page.keyboard.press('ArrowRight')
  await refreshKeeps(page, strip.getByRole('tab', { name: /two/ }))
  await expect(strip.getByRole('tab', { name: /two/ })).toHaveText('two 1')
  await page.keyboard.press('ArrowRight')
  await expect(strip.getByRole('tab', { name: /three/ })).toBeFocused()
})

test('tabs keep the typed text of the open panel', async ({ page }) => {
  const notes = page.getByRole('textbox', { name: 'Notes of one' })
  await notes.fill('abc')
  await refreshKeeps(page, notes)
  await expect(notes).toHaveValue('abc')
  await expect(page.getByTestId('tabs').getByRole('tab', { name: /one/ })).toContainText('one 1')
})

test('step form keeps typed text while a description shows it', async ({ page }) => {
  const host = page.getByRole('textbox', { name: 'Host name' })
  await host.focus()
  await page.keyboard.type('db.example')
  await expect(host).toHaveValue('db.example')
  await expect(host).toBeFocused()
  await expect(page.getByTestId('steps')).toContainText('db.example')
})

test('open menu keeps the focus when a label changes', async ({ page }) => {
  await page.getByTestId('list-menu').focus()
  await page.keyboard.press('Enter')
  const first = page.getByRole('menuitem', { name: /one/ })
  await refreshKeeps(page, first)
  await expect(first).toHaveText('one 1')
  await page.keyboard.press('ArrowDown')
  await expect(page.getByRole('menuitem', { name: /two/ })).toBeFocused()
})

test('open select keeps the focus when its options are built again', async ({ page }) => {
  await page.getByTestId('list-select').focus()
  await page.keyboard.press('Enter')
  await refreshKeeps(page, page.getByRole('option', { name: /one/ }))
  await page.keyboard.press('ArrowDown')
  await expect(page.getByRole('option', { name: /two/ })).toBeFocused()
})

test('table keeps the focused cell and header', async ({ page }) => {
  const table = page.getByTestId('table')
  await table.getByRole('gridcell').nth(1).focus()
  await refreshKeeps(page, table.getByRole('gridcell').nth(1))
  await expect(table.getByRole('gridcell').nth(1)).toHaveText('two 1')

  const header = table.getByRole('button', { name: /Name/ })
  await header.focus()
  await refreshKeeps(page, header)
})

test('tree keeps the focused item', async ({ page }) => {
  const item = page.getByTestId('tree').getByRole('treeitem', { name: /two/ })
  await item.focus()
  await refreshKeeps(page, item)
  await expect(item).toHaveText('two 1')
})
