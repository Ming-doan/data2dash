import { type ChildProcess, spawn } from 'node:child_process'
import { mkdirSync, mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import AxeBuilder from '@axe-core/playwright'
import { expect, type Page, test } from '@playwright/test'
import { type RunningServer, startServer } from './server'
import { signIn } from './session'

// The plain runner, without its image. Its worker is the program next to it.
const RUNNER = resolve(import.meta.dirname, '../../../target/debug/data2dash-runner')
const SHOTS = process.env.D2D_E2E_SCREENSHOTS
/** `wide` has this many columns. */
const WIDE_COLUMNS = 200

test.describe.configure({ mode: 'serial' })

let server: RunningServer
let folder: string
let runner: ChildProcess | undefined
let page: Page
let projectId: string

async function api<T>(method: string, path: string, body?: object): Promise<T> {
  return page.evaluate(
    async ([method, path, body]) => {
      const response = await fetch(path as string, {
        method: method as string,
        headers: { 'content-type': 'application/json' },
        body: (body as string) ?? null,
      })
      return response.status === 204 ? null : response.json()
    },
    [method, path, body ? JSON.stringify(body) : null],
  ) as Promise<T>
}

function writeDatabase(path: string) {
  const columns = Array.from({ length: WIDE_COLUMNS - 1 }, (_, i) => `c${i + 1}`)
  const numbers = (last: number) =>
    `WITH RECURSIVE r(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM r WHERE n < ${last})`
  const database = new DatabaseSync(path)
  database.exec(`
    CREATE TABLE samples (id INTEGER PRIMARY KEY, big INTEGER, note TEXT, data BLOB);
    INSERT INTO samples VALUES
      (1, 9223372036854775807, NULL, x'00ff'),
      (2, -9007199254740993, '', NULL),
      (3, 3, replace(hex(zeroblob(5000)), '00', 'ab'), NULL);
    ${numbers(250)} INSERT INTO samples SELECT n, n, 'note ' || n, NULL FROM r WHERE n > 3;
    CREATE TABLE wide (id INTEGER PRIMARY KEY, ${columns.map((c) => `${c} TEXT`).join(', ')});
    ${numbers(300)} INSERT INTO wide
      SELECT n, ${columns.map((c) => `'${c} of ' || n`).join(', ')} FROM r;
  `)
  database.close()
}

test.beforeAll(async ({ browser }) => {
  server = await startServer()
  folder = mkdtempSync(join(tmpdir(), 'd2d-explore-'))
  mkdirSync(join(folder, 'import'))
  writeDatabase(join(folder, 'import/shop.sqlite'))

  // Colours that are still changing after a switch of the theme would fail the contrast check.
  const context = await browser.newContext({
    viewport: { width: 1280, height: 800 },
    reducedMotion: 'reduce',
  })
  await context.grantPermissions(['clipboard-read', 'clipboard-write'])
  page = await context.newPage()
  await signIn(page, server.url)
  const created = await api<{ runner: { id: string }; pairing: { code: string } }>(
    'POST',
    '/api/v1/runners',
    { name: 'Test machine' },
  )
  runner = spawn(RUNNER, [], {
    env: {
      PATH: process.env.PATH,
      D2D_SERVER_URL: server.url,
      D2D_DATA_DIR: join(folder, 'data'),
      D2D_IMPORT_DIR: join(folder, 'import'),
      D2D_PAIRING_CODE: created.pairing.code,
    },
    stdio: 'ignore',
  })
  await expect.poll(runnerStatus).toBe('online')
  projectId = (
    await api<{ id: string }>('POST', '/api/v1/projects', { runner_id: created.runner.id })
  ).id

  await page.goto(`${server.url}/projects/${projectId}/sources/new`)
  await page.getByTestId('connector-sqlite').click()
  await page.getByRole('radio', { name: 'Use a file in the import folder' }).check()
  await page.getByRole('radio', { name: /shop\.sqlite/ }).check()
  await page.getByTestId('stepform-next').click()
  await expect(page.getByTestId('test-ok')).toBeVisible()
  await page.getByTestId('stepform-next').click()
  await expect(page.getByTestId('table-count')).toContainText('2 of 2')
  await page.getByTestId('stepform-next').click()
  await page.getByTestId('stepform-finish').click()
  await expect(page.getByTestId('source-item')).toContainText('Ready')
})

test.afterAll(async () => {
  runner?.kill('SIGKILL')
  await page?.context().close()
  await server?.stop()
  if (folder) rmSync(folder, { recursive: true, force: true })
})

async function runnerStatus() {
  const runners = await api<{ status: string }[]>('GET', '/api/v1/runners')
  return runners[0]?.status
}

async function accessible(label: string) {
  const { violations } = await new AxeBuilder({ page }).analyze()
  expect(
    violations.map((found) => `${found.id}: ${found.nodes.map((node) => node.target).join(' ')}`),
    label,
  ).toEqual([])
}

/** Checks a screen in the dark theme and on a phone, and takes pictures when they are asked for. */
async function screen(name: string) {
  const picture = async (kind: string) => {
    if (!SHOTS) return
    await page.screenshot({ path: join(SHOTS, `${name}-${kind}.png`), animations: 'disabled' })
  }
  const before = page.viewportSize() ?? { width: 1280, height: 800 }
  await accessible(name)
  await picture('light')
  await page.emulateMedia({ colorScheme: 'dark' })
  await accessible(`${name} dark`)
  await picture('dark')
  await page.emulateMedia({ colorScheme: 'light' })
  await page.setViewportSize({ width: 360, height: 740 })
  // The app does not fold its sidebar by itself. A person on a phone does.
  const sidebar = page.getByTestId('sidebar-toggle')
  await sidebar.click()
  // The sidebar takes a moment to fold.
  const overflow = () =>
    page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth)
  await expect.poll(overflow, `${name} scrolls sideways on a phone`).toBeLessThanOrEqual(0)
  await picture('phone')
  await sidebar.click()
  await page.setViewportSize(before)
}

const tree = () => page.getByRole('tree')
const item = (name: string | RegExp) => tree().getByRole('treeitem', { name })
const position = () => page.getByTestId('rows-position')
const cell = (row: number, column: number) =>
  page.locator(`tr[aria-rowindex="${row + 1}"] [aria-colindex="${column}"]`)

test('the tree opens a table with the keyboard', async () => {
  await page.goto(`${server.url}/projects/${projectId}/sources`)
  const source = tree().getByRole('treeitem').first()
  await expect(source).toHaveAttribute('aria-level', '1')
  await source.focus()
  await page.keyboard.press('ArrowRight')
  await expect(item(/samples/)).toHaveAttribute('aria-level', '2')
  await page.keyboard.press('ArrowRight')
  await expect(item(/samples/)).toBeFocused()
  await page.keyboard.press('Enter')

  await expect(position()).toContainText('Rows 1 to 100')
  await expect(cell(1, 2)).toContainText('9223372036854775807')
  await expect(cell(2, 2)).toContainText('-9007199254740993')
  await expect(cell(1, 3)).toHaveText('NULL')
  await expect(cell(2, 3)).toHaveText('(empty)')
  await expect(cell(1, 4)).toContainText('binary · 2 bytes')
  await expect(cell(3, 3).getByTestId('cell-cut')).toBeVisible()
  await screen('rows')
})

test('a cell is copied with the keyboard and with the mouse', async () => {
  await cell(1, 2).focus()
  await page.keyboard.press('ControlOrMeta+c')
  await expect
    .poll(() => page.evaluate(() => navigator.clipboard.readText()))
    .toBe('9223372036854775807')
  await cell(2, 2).hover()
  await cell(2, 2).getByRole('button', { name: 'Copy cell' }).click()
  await expect
    .poll(() => page.evaluate(() => navigator.clipboard.readText()))
    .toBe('-9007199254740993')
})

test('the pages go on to the last row', async () => {
  const next = page.getByTestId('rows-next')
  await next.click()
  await expect(position()).toContainText('Rows 101 to 200')
  await expect(cell(1, 1)).toHaveText('101')
  await next.click()
  await expect(position()).toContainText('Rows 201 to 250')
  await expect(next).toBeDisabled()
  await page.getByTestId('rows-previous').click()
  await expect(position()).toContainText('Rows 101 to 200')
})

test('a table with 200 columns holds only the cells in view', async () => {
  await page.getByTestId('catalog-search').fill('wide')
  await item(/wide/).click()
  await expect(position()).toContainText('Rows 1 to 100')
  const grid = page.getByRole('grid')
  await expect(grid).toHaveAttribute('aria-colcount', String(WIDE_COLUMNS))
  const cells = () => page.getByRole('gridcell').count()
  expect(await cells()).toBeLessThan(600)
  await screen('wide')

  // One step of scrolling per frame, over all columns and down the rows.
  const measured = await grid.locator('..').evaluate(async (scroller) => {
    const frame = () => new Promise<number>((done) => requestAnimationFrame(done))
    const frames: number[] = []
    const steps = 240
    let last = await frame()
    for (let step = 1; step <= steps; step++) {
      scroller.scrollLeft = ((scroller.scrollWidth - scroller.clientWidth) * step) / steps
      scroller.scrollTop = ((scroller.scrollHeight - scroller.clientHeight) * step) / steps
      const now = await frame()
      frames.push(now - last)
      last = now
    }
    frames.sort((a, b) => a - b)
    const at = (share: number) => Math.round(frames[Math.floor((frames.length - 1) * share)] ?? 0)
    return { frames: steps, median: at(0.5), p95: at(0.95), max: at(1) }
  })
  console.log('scroll of 200 columns, ms per frame:', JSON.stringify(measured))
  await expect(cell(100, WIDE_COLUMNS)).toHaveText('c199 of 100')
  expect(await cells()).toBeLessThan(600)
})

test('with the runner offline the tree stays and the table says why', async () => {
  await page.getByTestId('catalog-search').fill('')
  runner?.kill('SIGKILL')
  await expect.poll(runnerStatus).toBe('offline')
  await page.getByTestId('rows-next').click()
  const error = page.getByTestId('rows-error')
  await expect(error).toContainText('runner')
  await expect(error.getByRole('button', { name: 'Retry' })).toBeVisible()
  await expect(tree().getByRole('treeitem').first()).toBeVisible()
  await screen('offline')

  // The tree comes from the server, so a fresh page can still open it.
  await page.reload()
  await tree().getByRole('treeitem').first().focus()
  await page.keyboard.press('ArrowRight')
  await expect(item(/wide/)).toBeVisible()
  await expect(page.getByTestId('rows-error')).toBeVisible()
})

test('the screens are in Vietnamese too', async () => {
  await api('PATCH', '/api/v1/auth/me', { language: 'vi' })
  await page.evaluate(() => localStorage.setItem('d2d.locale', 'vi'))
  await page.reload()
  await expect(page.getByTestId('rows-error')).toContainText('Danh sách bảng vẫn còn')
  await screen('offline-vi')
})
