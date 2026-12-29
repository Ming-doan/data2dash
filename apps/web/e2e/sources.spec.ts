import { type ChildProcess, spawn } from 'node:child_process'
import { copyFileSync, mkdirSync, mkdtempSync, readdirSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import AxeBuilder from '@axe-core/playwright'
import { expect, type Page, test } from '@playwright/test'
import { type Database, ENGINES, startDatabase } from './databases'
import { type RunningServer, startServer } from './server'
import { signIn } from './session'
import { workbook } from './xlsx'

// The plain runner, without its image. Its worker is the program next to it.
const RUNNER = resolve(import.meta.dirname, '../../../target/debug/data2dash-runner')
const READER_PASSWORD = 'only-for-this-test-9x'
const SHOTS = process.env.D2D_E2E_SCREENSHOTS

test.describe.configure({ mode: 'serial' })

let server: RunningServer
let folder: string
let runner: ChildProcess | undefined
let page: Page
let projectId: string
/** What the browser sent, to show that no password is in it. */
const sent: string[] = []

const file = (name: string) => join(folder, name)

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

test.beforeAll(async ({ browser }) => {
  server = await startServer()
  folder = mkdtempSync(join(tmpdir(), 'd2d-sources-'))
  mkdirSync(file('import'))
  const database = new DatabaseSync(file('import/sales.sqlite'))
  database.exec(
    'CREATE TABLE sales (id INTEGER PRIMARY KEY, total REAL); INSERT INTO sales VALUES (1, 2.5)',
  )
  database.close()

  // The accessibility check needs a page of a context.
  page = await (await browser.newContext()).newPage()
  page.on('request', (request) => sent.push(`${request.url()} ${request.postData() ?? ''}`))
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
      D2D_DATA_DIR: file('data'),
      D2D_IMPORT_DIR: file('import'),
      D2D_PAIRING_CODE: created.pairing.code,
    },
    stdio: 'ignore',
  })
  await expect
    .poll(async () => {
      const runners = await api<{ status: string }[]>('GET', '/api/v1/runners')
      return runners[0]?.status
    })
    .toBe('online')
  projectId = (
    await api<{ id: string }>('POST', '/api/v1/projects', { runner_id: created.runner.id })
  ).id
})

test.afterAll(async () => {
  runner?.kill('SIGKILL')
  await page?.context().close()
  await server?.stop()
  if (folder) rmSync(folder, { recursive: true, force: true })
})

async function openKind(kind: string) {
  await page.goto(`${server.url}/projects/${projectId}/sources`)
  await page.getByTestId('add-source').click()
  await page.getByTestId(`connector-${kind}`).click()
}

async function accessible(label: string) {
  const { violations } = await new AxeBuilder({ page }).analyze()
  expect(
    violations.map((found) => `${found.id}: ${found.nodes.map((node) => node.target).join(' ')}`),
    label,
  ).toEqual([])
}

/** The page in both themes and both languages, and on a phone, when pictures are asked for. */
async function picture(name: string) {
  if (!SHOTS) return
  const before = page.viewportSize() ?? { width: 1280, height: 720 }
  for (const theme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: theme })
    await page.screenshot({
      path: join(SHOTS, `${name}-${theme}.png`),
      fullPage: true,
      animations: 'disabled',
    })
  }
  await accessible(`${name} dark`)
  await page.emulateMedia({ colorScheme: 'light' })
  await page.setViewportSize({ width: 360, height: 740 })
  // The app does not fold its sidebar by itself. A person on a phone does.
  const sidebar = page.getByTestId('sidebar-toggle')
  await sidebar.click()
  await page.screenshot({
    path: join(SHOTS, `${name}-phone.png`),
    fullPage: true,
    animations: 'disabled',
  })
  const overflow = await page.evaluate(
    () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
  )
  expect(overflow, `${name} scrolls sideways on a phone`).toBeLessThanOrEqual(0)
  await sidebar.click()
  await page.setViewportSize(before)
}

const next = () => page.getByTestId('stepform-next').click()
const finish = () => page.getByTestId('stepform-finish').click()
const field = (key: string) => page.getByTestId(`field-${key}`).locator('input')

interface SavedSource {
  id: string
  name: string
  kind: string
  discovery_status: string
}

async function savedSource(kind: string): Promise<SavedSource> {
  const sources = await api<SavedSource[]>('GET', `/api/v1/projects/${projectId}/sources`)
  const found = sources.filter((source) => source.kind === kind).pop()
  expect(found, kind).toBeTruthy()
  return found as SavedSource
}

async function tableNames(kind: string): Promise<string[]> {
  const source = await savedSource(kind)
  await expect.poll(async () => (await savedSource(kind)).discovery_status).toBe('succeeded')
  const tables = await api<{ name: string }[]>(
    'GET',
    `/api/v1/projects/${projectId}/sources/${source.id}/tables`,
  )
  return tables.map((table) => table.name).sort()
}

async function pasteUrl(url: string) {
  await page.context().grantPermissions(['clipboard-read', 'clipboard-write'])
  await page.evaluate((text) => navigator.clipboard.writeText(text), url)
  const box = page.getByTestId('connection-url')
  await box.focus()
  await page.keyboard.press('ControlOrMeta+V')
}

async function expectNoPasswordLeft(password: string) {
  expect(sent.filter((request) => request.includes(password))).toEqual([])
  const stored = await page.evaluate(() => JSON.stringify([localStorage, sessionStorage]))
  expect(stored).not.toContain(password)
  expect(page.url()).not.toContain(password)
  expect(await page.content()).not.toContain(password)
}

test.describe('PostgreSQL', () => {
  let database: Database

  test.beforeAll(async () => {
    // The image may have to be downloaded first.
    test.setTimeout(300_000)
    database = await startDatabase(ENGINES.postgres)
    database.sql(`
      CREATE TABLE customers (id int PRIMARY KEY, name text);
      CREATE TABLE orders (id int PRIMARY KEY, customer_id int REFERENCES customers);
      CREATE TABLE audit_log (id int PRIMARY KEY);
    `)
  })
  test.afterAll(() => database?.remove())

  test('is added with a pasted URL and the read-only role of the page', async () => {
    await page.goto(`${server.url}/projects/${projectId}/sources`)
    await expect(page.getByTestId('project-sources-page')).toContainText('No sources yet')
    await page.getByTestId('add-source').click()
    await expect(page.getByTestId('connector-postgres')).toBeVisible()
    await accessible('grid')
    await picture('grid')
    await page.getByRole('searchbox', { name: 'Search sources' }).fill('postgre')
    await expect(page.getByTestId('connector-excel')).toHaveCount(0)
    await page.getByTestId('connector-postgres').click()

    // The statements of the page make the user that is used below.
    const snippet = (await page.getByTestId('read-only-sql').textContent()) as string
    database.sql(snippet.replace('change-me', READER_PASSWORD).replace('your_database', 'shop'))

    const url = `postgresql://data2dash_reader:${READER_PASSWORD}@127.0.0.1:${database.port}/shop?sslmode=disable`
    await pasteUrl(url)
    await expect(page.getByTestId('connection-url')).toHaveValue(
      url.replace(`:${READER_PASSWORD}`, ''),
    )
    await expect(field('host')).toHaveValue('127.0.0.1')
    await expect(field('database')).toHaveValue('shop')
    await expect(field('password')).toHaveValue(READER_PASSWORD)

    await field('password').fill('not-the-password')
    await accessible('details')
    await picture('details')
    await next()
    await expect(page.getByTestId('test-failed')).toContainText('The test failed: login')
    await accessible('failed test')
    await picture('test-failed')

    await page.getByRole('button', { name: 'Previous' }).click()
    await expect(field('host')).toHaveValue('127.0.0.1')
    await expect(field('username')).toHaveValue('data2dash_reader')
    await expect(field('password')).toHaveValue('')
    await field('database').fill('nothing_here')
    await field('password').fill(READER_PASSWORD)
    await next()
    await expect(page.getByTestId('test-failed')).toContainText('The test failed: database')

    await page.getByRole('button', { name: 'Previous' }).click()
    await field('database').fill('shop')
    await field('password').fill(READER_PASSWORD)
    await next()
    await expect(page.getByTestId('test-ok')).toBeVisible()
    // Only the warning about TLS: this user can only read.
    await expect(page.getByTestId('source-warning')).toHaveCount(1)
    await expect(page.getByTestId('source-warning')).toContainText('TLS is off.')
    await accessible('passed test')
    await picture('test-ok')

    await next()
    await expect(page.getByTestId('table-chooser')).toBeVisible()
    await page.getByRole('searchbox', { name: 'Search schemas and tables' }).fill('audit')
    await page.getByRole('checkbox', { name: 'audit_log' }).uncheck()
    await expect(page.getByTestId('table-count')).toContainText('2 of 3')
    await accessible('tables')
    await picture('tables')
    await next()
    await expect(page.getByTestId('source-finish')).toContainText('TLS is off.')
    await accessible('finish')
    await picture('finish')
    await finish()

    await expect(page.getByTestId('source-item')).toContainText('PostgreSQL')
    await expect(page.getByTestId('source-item')).toContainText('Ready')
    await accessible('sources')
    await picture('sources')
    expect(await tableNames('postgres')).toEqual(['customers', 'orders'])
    await expectNoPasswordLeft(READER_PASSWORD)
  })

  test('warns about a user that can do anything', async () => {
    database.sql(`ALTER ROLE postgres PASSWORD '${READER_PASSWORD}'`)
    await openKind('postgres')
    await field('host').fill('127.0.0.1')
    await field('port').fill(String(database.port))
    await field('database').fill('shop')
    await field('username').fill('postgres')
    await field('password').fill(READER_PASSWORD)
    await page.getByRole('button', { name: /TLS mode/ }).click()
    await page.getByRole('option', { name: /Off/ }).click()
    await next()
    await expect(page.getByTestId('test-ok')).toBeVisible()
    await expect(page.getByText('This database user is a superuser.')).toBeVisible()
  })
})

for (const engine of ['mariadb', 'mysql'] as const) {
  test.describe(engine, () => {
    let database: Database

    test.beforeAll(async () => {
      test.setTimeout(300_000)
      database = await startDatabase(ENGINES[engine])
      database.sql('CREATE TABLE products (id int PRIMARY KEY, name text);')
    })
    test.afterAll(() => database?.remove())

    test('is added with the read-only user of the page', async () => {
      await openKind('mysql')
      const snippet = (await page.getByTestId('read-only-sql').textContent()) as string
      database.sql(
        snippet
          .replace('change-this-strong-password', READER_PASSWORD)
          .replace('your_database', 'shop'),
      )
      const scheme = engine === 'mysql' ? 'mysql' : 'mariadb'
      await pasteUrl(
        `${scheme}://data2dash_ro:${READER_PASSWORD}@127.0.0.1:${database.port}/shop?ssl-mode=DISABLED`,
      )
      await expect(field('password')).toHaveValue(READER_PASSWORD)
      await next()
      await expect(page.getByTestId('test-ok')).toBeVisible()
      await expect(page.getByTestId('source-warning')).toContainText('TLS is off.')
      await next()
      await expect(page.getByTestId('table-count')).toContainText('1 of 1')
      await next()
      await finish()
      await expect(page.getByTestId('project-sources-page')).toBeVisible()
      expect(await tableNames('mysql')).toEqual(['products'])
      await expectNoPasswordLeft(READER_PASSWORD)
    })
  })
}

test.describe('files', () => {
  test('a SQLite file from the import folder', async () => {
    await openKind('sqlite')
    await page.getByRole('radio', { name: 'Use a file in the import folder' }).check()
    await page.getByRole('radio', { name: /sales\.sqlite/ }).check()
    await accessible('import folder')
    await picture('import-folder')
    await next()
    await expect(page.getByTestId('test-ok')).toBeVisible()
    await next()
    await expect(page.getByTestId('table-count')).toContainText('1 of 1')
    await next()
    await finish()
    await expect(page.getByTestId('project-sources-page')).toBeVisible()
    expect(await tableNames('sqlite')).toEqual(['sales'])
  })

  test('a SQLite file that is uploaded', async () => {
    copyFileSync(file('import/sales.sqlite'), file('shop.db'))
    await openKind('sqlite')
    await page.getByTestId('source-file-input').setInputFiles(file('shop.db'))
    await expect(page.getByTestId('upload-done')).toBeVisible()
    await next()
    await expect(page.getByTestId('test-ok')).toBeVisible()
    await next()
    await next()
    await finish()
    await expect(page.getByTestId('source-item')).not.toHaveCount(0)
    expect(await tableNames('sqlite')).toEqual(['sales'])
  })

  test('a CSV file', async () => {
    writeFileSync(file('cities.csv'), 'id;city;since\n1;Hue;31/12/2025\n2;Vinh;01/02/2026\n')
    await openKind('csv')
    await page.getByTestId('source-file-input').setInputFiles(file('cities.csv'))
    await expect(page.getByTestId('upload-done')).toBeVisible()
    await next()
    await expect(page.getByTestId('layout-grid')).toContainText('Vinh')
    await accessible('csv layout')
    await picture('csv-layout')
    await next()
    await finish()
    await expect(page.getByTestId('project-sources-page')).toBeVisible()
    expect(await tableNames('csv')).toEqual(['cities'])
  })

  test('an Excel file whose table does not start in the first cell', async () => {
    writeFileSync(
      file('report.xlsx'),
      workbook('Orders', {
        A1: 'Monthly report',
        C4: 'id',
        D4: 'city',
        C5: 1,
        D5: 'Hue',
        C6: 2,
        D6: 'Vinh',
      }),
    )
    await openKind('excel')
    await page.getByTestId('source-file-input').setInputFiles(file('report.xlsx'))
    await expect(page.getByTestId('upload-done')).toBeVisible()
    await next()
    const editor = page.getByTestId('table-editor').filter({ hasText: 'columns C to D' })
    await expect(editor.getByTestId('layout-grid')).toContainText(
      'Marked: rows 4 to 6, columns C to D. Row 4 holds the names.',
    )
    // The title above the table is no table of its own.
    const others = page.getByTestId('table-editor').filter({ hasNotText: 'columns C to D' })
    for (const other of await others.all()) {
      await other.getByText('Use this table').click()
    }
    await accessible('excel layout')
    await picture('excel-layout')
    await next()
    await expect(page.getByTestId('source-finish')).toBeVisible()
    await finish()
    await expect(page.getByTestId('project-sources-page')).toBeVisible()
    expect(await tableNames('excel')).toHaveLength(1)
  })

  test('a Parquet file', async () => {
    // The runner keeps a converted CSV file as Parquet, which makes a real file for this test.
    const kept = readdirSync(file('data'), { recursive: true, encoding: 'utf8' }).find((path) =>
      path.endsWith('.parquet'),
    )
    expect(kept).toBeTruthy()
    copyFileSync(join(file('data'), kept as string), file('places.parquet'))
    await openKind('parquet')
    await page.getByTestId('source-file-input').setInputFiles(file('places.parquet'))
    await expect(page.getByTestId('upload-done')).toBeVisible()
    await next()
    await expect(page.getByTestId('table-editor')).toBeVisible()
    await next()
    await finish()
    await expect(page.getByTestId('project-sources-page')).toBeVisible()
    expect(await tableNames('parquet')).toEqual(['places'])
  })
})

test('the screens are in Vietnamese too', async () => {
  await api('PATCH', '/api/v1/auth/me', { language: 'vi' })
  await page.evaluate(() => localStorage.setItem('d2d.locale', 'vi'))
  await page.goto(`${server.url}/projects/${projectId}/sources/new`)
  await expect(page.getByTestId('passwords-stay')).toContainText('Mật khẩu chỉ nằm trên runner')
  await picture('grid-vi')
  await page.getByTestId('connector-postgres').click()
  await expect(page.getByTestId('connect-flow')).toContainText('Tên máy chủ')
  await accessible('vietnamese details')
  await picture('details-vi')
  await page.goto(`${server.url}/projects/${projectId}/sources`)
  await expect(page.getByTestId('source-item').first()).toBeVisible()
  await picture('sources-vi')
})
