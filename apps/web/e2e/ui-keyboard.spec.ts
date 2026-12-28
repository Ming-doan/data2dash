import { expect, type Locator, type Page, test } from '@playwright/test'
import { type RunningServer, startViteDevServer } from './server'
import { openDevUi, screenshot } from './uiPage'

let server: RunningServer

test.beforeAll(async () => {
  server = await startViteDevServer()
})

test.afterAll(async () => {
  await server.stop()
})

test.beforeEach(async ({ page }) => {
  await openDevUi(page, server.url)
})

/** Moves the focus to the element the way a keyboard user does, so `:focus-visible` applies. */
async function tabTo(page: Page, target: Locator) {
  await target.focus()
  await page.keyboard.press('Shift+Tab')
  await page.keyboard.press('Tab')
  await expect(target).toBeFocused()
}

test('icon buttons and tooltips open their tooltip on keyboard focus', async ({ page }) => {
  await tabTo(page, page.getByRole('button', { name: 'Add query' }).first())
  await expect(page.getByRole('tooltip')).toHaveText('Add query')
  await screenshot(page, 'focus-icon-button')

  const disabled = page.getByRole('button', { name: 'Delete source' }).first()
  await tabTo(page, disabled)
  await expect(page.getByRole('tooltip')).toHaveText('Delete source')
  await expect(disabled).toHaveAttribute('aria-disabled', 'true')

  await tabTo(page, page.getByTestId('dev-tooltip-trigger'))
  await expect(page.getByRole('tooltip')).toContainText('keyboard focus')
})

/** Waits until the browser has reported a scroll, which it does with the next frame. */
async function nextFrame(page: Page) {
  await page.evaluate(
    () => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))),
  )
}

test('a tooltip opens when Tab scrolls its trigger into view', async ({ page }) => {
  for (const trigger of [
    page.getByRole('button', { name: 'Add query' }).first(),
    page.getByTestId('dev-tooltip-trigger'),
  ]) {
    await trigger.focus()
    await page.keyboard.press('Shift+Tab')
    await page.evaluate(() => window.scrollTo(0, 0))
    await nextFrame(page)
    await page.keyboard.press('Tab')
    await expect(trigger).toBeFocused()
    await nextFrame(page)
    await expect(page.getByRole('tooltip')).toBeVisible()
  }
})

for (const [trigger, inside] of [
  ['dev-dialog-trigger', 'textbox'],
  ['dev-right-panel-trigger', 'dialog'],
  ['dev-left-panel-trigger', 'dialog'],
] as const) {
  test(`${trigger}: the overlay takes, keeps and gives back the focus`, async ({ page }) => {
    await page.getByTestId(trigger).focus()
    await page.keyboard.press('Enter')
    const dialog = page.getByRole('dialog')
    await expect(dialog).toBeVisible()
    await expect(inside === 'textbox' ? dialog.getByRole('textbox') : dialog).toBeFocused()

    for (let press = 0; press < 5; press++) {
      await page.keyboard.press('Tab')
      await expect(dialog.locator(':focus')).toHaveCount(1)
    }

    // Escape closes an open tooltip first.
    if (await page.getByRole('tooltip').count()) await page.keyboard.press('Escape')
    await page.keyboard.press('Escape')
    await expect(dialog).toHaveCount(0)
    await expect(page.getByTestId(trigger)).toBeFocused()
  })
}

test('input, checkbox and select work with the keyboard', async ({ page }) => {
  const input = page.getByTestId('dev-input')
  await input.focus()
  await page.keyboard.type('Doanh thu')
  await expect(input).toHaveValue('Doanh thu')
  await page.keyboard.press('Tab')
  await expect(page.getByRole('button', { name: 'Clear' })).toBeFocused()
  await page.keyboard.press('Enter')
  await expect(input).toHaveValue('')

  const checkbox = page.getByTestId('dev-checkbox')
  await expect(checkbox).toBeChecked()
  await tabTo(page, checkbox)
  await screenshot(page, 'focus-checkbox')
  await page.keyboard.press('Space')
  await expect(checkbox).not.toBeChecked()

  const select = page.getByTestId('dev-select')
  await expect(select).toHaveAccessibleName(/Data source/)
  await select.focus()
  await page.keyboard.press('Enter')
  await expect(page.getByRole('option', { name: /PostgreSQL/ })).toBeFocused()
  await page.keyboard.press('ArrowDown')
  await page.keyboard.press('Enter')
  await expect(select).toContainText('MySQL')
  await expect(select).toBeFocused()
})

test('menus work with the keyboard', async ({ page }) => {
  for (const trigger of ['dev-menu-trigger', 'dev-icon-menu-trigger']) {
    await page.getByTestId(trigger).focus()
    const scrolled = await page.evaluate(() => window.scrollY)
    expect(scrolled).toBeGreaterThan(0)
    await page.keyboard.press('Enter')
    await expect(page.getByRole('menuitem', { name: 'Rename query' })).toBeFocused()
    // Opening a menu must not move the page.
    expect(await page.evaluate(() => window.scrollY)).toBe(scrolled)
    await page.keyboard.press('ArrowDown')
    await page.keyboard.press('Enter')
    await expect(page.getByTestId('dev-menu-choice')).toHaveText('Duplicate')
    await expect(page.getByTestId(trigger)).toBeFocused()
  }
})

test('tabs and the tab strip move with the arrow keys', async ({ page }) => {
  const tabs = page.getByTestId('dev-tabs')
  await tabTo(page, tabs.getByRole('tab', { name: 'Overview' }))
  await page.keyboard.press('ArrowRight')
  await expect(tabs.getByRole('tab', { name: /Sources/ })).toHaveAttribute('aria-selected', 'true')

  await page.setViewportSize({ width: 700, height: 800 })
  const strip = page.getByTestId('dev-tab-strip')
  await expect(strip.getByRole('button', { name: 'Scroll tabs right' })).toBeVisible()
  await tabTo(page, strip.getByRole('tab', { name: 'Overview' }))
  await page.keyboard.press('End')
  const last = strip.getByRole('tab', { name: 'Chi phí vận hành theo chi nhánh' })
  await expect(last).toBeFocused()
  await expect(last).toBeInViewport()
  await expect(strip.getByRole('button', { name: 'Scroll tabs right' })).toHaveAttribute(
    'aria-disabled',
    'true',
  )
  await expect(strip.getByRole('button', { name: 'New dashboard' })).toBeInViewport()
  await screenshot(page, 'tab-strip-end')
})

test('a toast can be opened and closed with the keyboard', async ({ page }) => {
  await page.getByTestId('dev-toast-err').focus()
  await page.keyboard.press('Enter')
  const toast = page.getByRole('status').filter({ hasText: 'The query timed out' })
  await expect(toast).toBeVisible()
  const close = toast.getByRole('button', { name: 'Close' })
  await close.focus()
  await page.keyboard.press('Enter')
  await expect(toast).toHaveCount(0)
})

test('the step form is filled with the keyboard', async ({ page }) => {
  const host = page.getByTestId('dev-step-host')
  const next = page.getByTestId('stepform-next').first()
  await expect(next).toBeDisabled()
  await host.focus()
  await page.keyboard.type('db.example.com')
  await expect(next).toBeEnabled()
  await next.focus()
  await page.keyboard.press('Enter')
  await expect(page.getByText('The certificate and the read-only login are checked.')).toBeVisible()
  await page.getByRole('button', { name: 'Previous' }).first().focus()
  await page.keyboard.press('Enter')
  await expect(host).toHaveValue('db.example.com')
})

test('the table sorts, moves and copies with the keyboard', async ({ page, context }) => {
  await context.grantPermissions(['clipboard-read', 'clipboard-write'])
  const table = page.getByTestId('dev-table')
  const region = table.getByRole('button', { name: /Region/ })
  await tabTo(page, region)
  await page.keyboard.press('Enter')
  await expect(table.getByRole('columnheader', { name: /Region/ })).toHaveAttribute(
    'aria-sort',
    'ascending',
  )

  const cells = table.getByRole('gridcell')
  await cells.first().focus()
  await page.keyboard.press('ArrowDown')
  await page.keyboard.press('ArrowRight')
  await expect(cells.nth(6)).toBeFocused()
  const value = (await cells.nth(6).textContent()) as string
  await screenshot(page, 'focus-table-cell')
  await page.keyboard.press('Enter')
  await expect(table.getByRole('status')).toHaveText('Copied')
  expect(await page.evaluate(() => navigator.clipboard.readText())).toBe(value)
})

test('the tree opens, moves and selects with the keyboard', async ({ page }) => {
  const tree = page.getByTestId('dev-tree')
  const orders = tree.getByRole('treeitem', { name: /don_hang_2026/ })
  await tabTo(page, orders)
  await screenshot(page, 'focus-tree')
  await page.keyboard.press('ArrowLeft')
  await expect(orders).toHaveAttribute('aria-expanded', 'false')
  await expect(orders).toBeFocused()
  await page.keyboard.press('ArrowDown')
  await expect(tree.getByRole('treeitem', { name: /luu_tru_cu/ })).toBeFocused()
  await page.keyboard.press('ArrowDown')
  await page.keyboard.press('Enter')
  await expect(tree.getByRole('treeitem', { name: /bang_tong_hop/ })).toHaveAttribute(
    'aria-selected',
    'true',
  )
})

test('the back control goes home with the keyboard and stays in place there', async ({ page }) => {
  // Nothing on the page may scroll it while it loads.
  expect(await page.evaluate(() => window.scrollY)).toBe(0)
  const logo = page.getByTestId('topbar-logo')
  const before = await logo.boundingBox()
  await page.getByTestId('topbar-back').focus()
  await page.keyboard.press('Enter')
  await expect(page.getByTestId('projects-page')).toBeVisible()
  await expect(page.getByTestId('topbar-back')).toHaveAttribute('aria-disabled', 'true')
  expect(await logo.boundingBox()).toEqual(before)
})
