import { flush } from 'solid-js'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  click,
  fakeServer,
  find,
  json,
  openPage,
  PROJECT_ID,
  pageText,
  SOURCE_ID,
  type,
  until,
} from './testServer'

const SCHEMA_ID = '01950000-0000-7000-8000-0000000000d1'
const ORDERS = '01950000-0000-7000-8000-0000000000e1'
const USERS = '01950000-0000-7000-8000-0000000000e2'
const PAGE = `/projects/${PROJECT_ID}/sources`
const OPEN_ORDERS = `${PAGE}?source=${SOURCE_ID}&table=${ORDERS}`
const tables = `sources/${SOURCE_ID}/tables`

const source = {
  id: SOURCE_ID,
  project_id: PROJECT_ID,
  name: 'Warehouse',
  kind: 'postgres',
  config: {},
  warnings: [],
  discovery_status: 'succeeded',
}

const table = (id: string, name: string) => ({
  id,
  source_id: SOURCE_ID,
  schema_id: SCHEMA_ID,
  database_name: '',
  schema_name: 'public',
  name,
  kind: 'table',
})

const column = (name: string, canonical_type: string, is_indexed = false) => ({
  id: `id-of-${name}`,
  name,
  data_type: canonical_type,
  canonical_type,
  is_indexed,
})

const page = (changes: object = {}) => ({
  columns: [
    { name: 'id', data_type: 'bigint', canonical_type: 'int64' },
    { name: 'note', data_type: 'text', canonical_type: 'text' },
    { name: 'raw', data_type: 'bytea', canonical_type: 'binary' },
    { name: 'meta', data_type: 'jsonb', canonical_type: 'json' },
  ],
  rows: [
    ['9223372036854775807', null, 'AAECAw==', { a: 1 }],
    ['2', '', null, 'long text'],
  ],
  cut: [{ row: 1, column: 3 }],
  next: 'second',
  offset_limit_reached: false,
  total_rows_estimate: 10_000_000,
  ...changes,
})

function server() {
  const fake = fakeServer([])
  fake.sources = [source]
  const answer = (route: string, body: unknown) => {
    fake.answers[route] = () => json(body)
  }
  answer(`GET sources/${SOURCE_ID}/schemas`, [
    { id: SCHEMA_ID, source_id: SOURCE_ID, database_name: '', schema_name: 'public' },
  ])
  answer(`GET ${tables}`, [table(ORDERS, 'orders'), table(USERS, 'users')])
  for (const [id, name] of [
    [ORDERS, 'orders'],
    [USERS, 'users'],
  ] as const) {
    answer(`GET ${tables}/${id}`, table(id, name))
    answer(`GET ${tables}/${id}/columns`, [
      column('id', 'int64', true),
      column('note', 'text'),
      column('raw', 'binary'),
      column('meta', 'json'),
    ])
    answer(`POST ${tables}/${id}/rows`, page())
  }
  return fake
}

let close: (() => void) | undefined
afterEach(() => close?.())
beforeEach(() => vi.stubGlobal('navigator', { ...navigator, language: 'en' }))
afterEach(() => vi.unstubAllGlobals())

const items = () => [...document.querySelectorAll<HTMLElement>('[role="treeitem"]')]
const item = (name: string) => items().find((row) => row.textContent?.startsWith(name))
const cells = () => [...document.querySelectorAll<HTMLElement>('[role="gridcell"]')]
const press = (element: Element | null | undefined, key: string, init: KeyboardEventInit = {}) => {
  element?.dispatchEvent(new KeyboardEvent('keydown', { key, bubbles: true, ...init }))
  flush()
}
const rowRequests = (fake: ReturnType<typeof server>, id = ORDERS) =>
  fake.called(`POST ${tables}/${id}/rows`).map((call) => call.body)

describe('the tree of the sources', () => {
  it('reads the children of a node when it is opened', async () => {
    const fake = server()
    close = openPage(PAGE)
    const root = await until(() => item('Warehouse'))
    expect(fake.called(`GET sources/${SOURCE_ID}/schemas`)).toHaveLength(0)

    root.focus()
    press(root, 'ArrowRight')
    const schema = await until(() => item('public'))
    expect(fake.called(`GET ${tables}`)).toHaveLength(0)
    press(schema, 'ArrowRight')
    const orders = await until(() => item('orders'))
    expect(orders.getAttribute('aria-level')).toBe('3')
    expect(orders.getAttribute('aria-expanded')).toBe('false')
    press(orders, 'ArrowRight')
    await until(() => item('raw'))
  })

  it('searches on the server and opens the table of a column', async () => {
    const fake = server()
    fake.answers['GET catalog-search'] = () =>
      json({
        matches: [
          {
            source_id: SOURCE_ID,
            schema_id: SCHEMA_ID,
            database_name: '',
            schema_name: 'public',
            table_id: ORDERS,
            table_name: 'orders',
            table_kind: 'table',
            column_id: 'id-of-note',
            column_name: 'note',
          },
        ],
        more: true,
      })
    close = openPage(PAGE)
    await until(() => item('Warehouse'))

    type(find('catalog-search'), 'note')
    const found = await until(() => item('note'))

    expect(fake.called('GET catalog-search')[0]?.url).toContain('search=note')
    expect(find('search-more')).toBeTruthy()
    found.click()
    await until(() => cells().length === 8)
    expect(rowRequests(fake)).toEqual([{ sort: null, cursor: null }])
  })
})

describe('the rows of a table', () => {
  it('shows each kind of value so that it cannot be mistaken', async () => {
    server()
    close = openPage(OPEN_ORDERS)
    await until(() => cells().length === 8)

    const text = cells().map((cell) => cell.textContent)
    expect(text[0]).toBe('9223372036854775807')
    expect(text[1]).toBe('NULL')
    expect(text[2]).toContain('binary · 4 bytes')
    expect(text[3]).toBe('{"a":1}')
    expect(text[5]).toBe('(empty)')
    expect(text[6]).toBe('NULL')
    expect(cells()[7]?.querySelector('[data-testid="cell-cut"]')).toBeTruthy()
    expect(document.querySelectorAll('[data-testid="cell-cut"]')).toHaveLength(1)
    expect(find('rows-position')?.textContent).toBe('Rows 1 to 2 of about 10,000,000')
  })

  it('copies a cell with the keyboard', async () => {
    const writeText = vi.fn(async () => {})
    vi.stubGlobal('navigator', { ...navigator, language: 'en', clipboard: { writeText } })
    server()
    close = openPage(OPEN_ORDERS)
    await until(() => cells().length === 8)

    cells()[0]?.focus()
    press(cells()[0], 'c', { ctrlKey: true })

    expect(writeText).toHaveBeenCalledWith('9223372036854775807')
  })

  it('says that a copy of a cut cell holds only a part', async () => {
    vi.stubGlobal('navigator', {
      ...navigator,
      language: 'en',
      clipboard: { writeText: async () => {} },
    })
    server()
    close = openPage(OPEN_ORDERS)
    await until(() => cells().length === 8)
    const announced = () =>
      [...document.querySelectorAll('[role="status"]')].map((status) => status.textContent)

    // The last cell of the second row is cut.
    cells()[7]?.focus()
    press(cells()[7], 'c', { ctrlKey: true })
    await until(() => announced().includes('Copied (cut value)'))

    cells()[0]?.focus()
    press(cells()[0], 'c', { ctrlKey: true })
    await until(() => announced().includes('Copied'))
  })

  it('pages by the marker and sorts only an indexed column', async () => {
    const fake = server()
    close = openPage(OPEN_ORDERS)
    await until(() => cells().length === 8)
    const headers = () => [...document.querySelectorAll('th')]
    await until(() => headers()[0]?.querySelector('button'))
    expect(headers().filter((header) => header.querySelector('button'))).toHaveLength(1)

    await click(() => find('rows-next'))
    await until(() => find('rows-position')?.textContent?.startsWith('Rows 3 to 4'))
    await click(() => find('rows-previous'))
    await until(() => find('rows-position')?.textContent?.startsWith('Rows 1 to 2'))
    await click(() => headers()[0]?.querySelector('button'))
    await until(() => rowRequests(fake).length === 4)

    expect(rowRequests(fake)).toEqual([
      { sort: null, cursor: null },
      { sort: null, cursor: 'second' },
      { sort: null, cursor: null },
      { sort: { column_id: 'id-of-id', direction: 'asc' }, cursor: null },
    ])
  })

  it('shows the rows without the sort when no index gives it any more', async () => {
    const fake = server()
    const route = `POST ${tables}/${ORDERS}/rows`
    close = openPage(OPEN_ORDERS)
    await until(() => cells().length === 8)
    const usual = fake.answers[route]
    fake.answers[route] = () =>
      json({ code: 'sort_not_allowed', message_key: 'errors.sort_not_allowed', details: null }, 400)
    await click(() => document.querySelector('th button'))

    await until(() => find('rows-error'))
    if (usual) fake.answers[route] = usual
    await click(() => find('rows-unsorted'))
    await until(() => cells().length === 8)
    expect(rowRequests(fake).at(-1)).toEqual({ sort: null, cursor: null })
  })

  it('says why the list ends at the offset limit', async () => {
    const fake = server()
    fake.answers[`POST ${tables}/${ORDERS}/rows`] = () =>
      json(page({ next: null, offset_limit_reached: true }))
    close = openPage(OPEN_ORDERS)

    await until(() => find('offset-limit'))
    expect((find('rows-next') as HTMLButtonElement).disabled).toBe(true)
  })

  it('keeps the tree when the runner is offline, and reads again on retry', async () => {
    const fake = server()
    const route = `POST ${tables}/${ORDERS}/rows`
    const usual = fake.answers[route]
    fake.answers[route] = () =>
      json({ code: 'runner_offline', message_key: 'errors.runner_offline', details: null }, 503)
    close = openPage(OPEN_ORDERS)

    const error = await until(() => find('rows-error'))
    expect(error.textContent).toContain('The list of tables stays.')
    expect(item('Warehouse')).toBeTruthy()
    expect(pageText()).not.toContain('This table has no rows.')

    if (usual) fake.answers[route] = usual
    await click(() => error.querySelector('button'))
    await until(() => cells().length === 8)
  })

  it('never shows the rows of the table before', async () => {
    const fake = server()
    let late: (() => void) | undefined
    fake.answers[`POST ${tables}/${USERS}/rows`] = () =>
      new Promise((resolve) => {
        late = () => resolve(json(page({ rows: [['77', 'of users', null, null]], cut: [] })))
      })
    close = openPage(OPEN_ORDERS)
    await until(() => cells().length === 8)
    const root = await until(() => item('Warehouse'))
    root.focus()
    press(root, 'ArrowRight')
    press(await until(() => item('public')), 'ArrowRight')

    await click(() => item('users'))
    await until(() => late)
    expect(cells()).toHaveLength(0)

    await click(() => item('orders'))
    await until(() => cells().length === 8)
    late?.()
    await new Promise((resolve) => setTimeout(resolve, 20))
    flush()
    expect(pageText()).not.toContain('of users')
    expect(cells()).toHaveLength(8)
  })

  it('has only the cells in view of 200 columns in the page', async () => {
    const fake = server()
    const names = Array.from({ length: 200 }, (_, index) => `column_${index}`)
    fake.answers[`POST ${tables}/${ORDERS}/rows`] = () =>
      json(
        page({
          columns: names.map((name) => ({ name, data_type: 'text', canonical_type: 'text' })),
          rows: Array.from({ length: 100 }, () => names),
          cut: [],
        }),
      )
    close = openPage(OPEN_ORDERS)

    await until(() => cells().length > 0)

    expect(cells().length).toBeLessThan(600)
    expect(document.querySelectorAll('th').length).toBeLessThan(12)
  })
})

describe('the tabs of the sources area', () => {
  it('names the two views that are not built, without a button that does nothing', async () => {
    server()
    for (const path of ['relationship', 'query']) {
      close = openPage(`${PAGE}/${path}`)
      const view = await until(() => find('sources-soon-page'))
      expect(view.textContent).toContain('not built yet')
      expect(view.querySelectorAll('button')).toHaveLength(0)
      expect(view.querySelector('[aria-current="page"]')).toBe(find(`tab-${path}`))
      close()
    }
    close = undefined
  })
})
