import { expect, type Page, test } from '@playwright/test'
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
  await openFixture(page, server.url, 'table')
})

const table = (page: Page) => page.getByTestId('large-table')
const scroller = (page: Page) => table(page).locator('.overflow-auto')
const heightOf = (page: Page, selector: string) =>
  page
    .locator(selector)
    .first()
    .evaluate((node) => node.getBoundingClientRect().height)

test('token sizes are the sizes they name and follow the browser setting', async ({ page }) => {
  const sizes = () =>
    page.evaluate(() => ({
      root: getComputedStyle(document.documentElement).fontSize,
      body: getComputedStyle(document.body).fontSize,
      cell: getComputedStyle(document.querySelector('[role="gridcell"]') as Element).fontSize,
    }))
  expect(await sizes()).toEqual({ root: '16px', body: '14px', cell: '12px' })

  const session = await page.context().newCDPSession(page)
  await session.send('Page.enable')
  await session.send('Page.setFontSizes', { fontSizes: { standard: 20 } })
  await expect.poll(sizes).toEqual({ root: '20px', body: '17.5px', cell: '15px' })
})

test('rows have the height that virtual scrolling counts with', async ({ page }) => {
  const rowHeight = await page.evaluate(async () => {
    const path = '/src/components/index.ts'
    return ((await import(path)) as { TABLE_ROW_HEIGHT_PX: number }).TABLE_ROW_HEIGHT_PX
  })
  expect(await heightOf(page, '[data-testid="large-table"] tbody tr[data-row-id]')).toBe(rowHeight)

  const total = () => scroller(page).evaluate((node) => node.scrollHeight)
  const whole = await total()
  for (const step of ['middle', 'all'] as const) {
    await control(page, step)
    await expect.poll(total, step).toBe(whole)
  }

  const treeRow = await page.evaluate(async () => {
    const path = '/src/components/index.ts'
    return ((await import(path)) as { TREE_ROW_HEIGHT_PX: number }).TREE_ROW_HEIGHT_PX
  })
  expect(await heightOf(page, '[data-testid="small-tree"] [role="treeitem"]')).toBe(treeRow)
})

test('sorting while the caller loads keeps the grid, the focus and the position', async ({
  page,
}) => {
  const header = table(page).getByRole('button', { name: /Column 4/ })
  await header.focus()
  const left = await scroller(page).evaluate((node) => node.scrollLeft)
  expect(left).toBeGreaterThan(0)
  await page.keyboard.press('Enter')
  await expect(table(page).getByRole('grid')).toHaveAttribute('aria-busy', 'true')
  await expect(header).toBeFocused()
  expect(await scroller(page).evaluate((node) => node.scrollLeft)).toBe(left)
  await control(page, 'loaded')
  await expect(table(page).getByRole('grid')).not.toHaveAttribute('aria-busy', 'true')
  await expect(header).toBeFocused()
})

test('the sticky header never covers the focused cell', async ({ page }) => {
  await control(page, 'all')
  await table(page).getByRole('gridcell').nth(1).focus()
  for (let press = 0; press < 30; press++) await page.keyboard.press('ArrowDown')
  for (let press = 0; press < 25; press++) {
    await page.keyboard.press('ArrowUp')
    const covered = await page.evaluate(() => {
      const cell = document.activeElement as HTMLElement
      const head = cell.closest('table')?.querySelector('th') as HTMLElement
      return head.getBoundingClientRect().bottom - cell.getBoundingClientRect().top
    })
    expect(covered, `after ${press + 1} steps up`).toBeLessThanOrEqual(0.5)
  }
})

test('Enter and Space reach a button inside a cell', async ({ page }) => {
  const button = table(page).getByRole('button', { name: 'Run' }).first()
  await button.focus()
  await page.keyboard.press('Enter')
  await expect(page.getByTestId('presses')).toHaveText('1')
  await page.keyboard.press('Space')
  await expect(page.getByTestId('presses')).toHaveText('2')
})

test('headers line up and an error alone has one bottom line', async ({ page }) => {
  const header = table(page).getByRole('button', { name: /Column 0/ })
  const [name, type] = await Promise.all(
    ['Column 0', 'text'].map((text) =>
      header.getByText(text, { exact: true }).evaluate((node) => {
        const range = document.createRange()
        range.selectNodeContents(node)
        return range.getBoundingClientRect().left
      }),
    ),
  )
  expect(type).toBeCloseTo(name as number, 0)

  const banner = page.getByTestId('failed-table').getByRole('alert')
  await expect(banner).toHaveCSS('border-bottom-width', '0px')
})
