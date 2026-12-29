import { flush } from 'solid-js'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { excel, sqlite } from './testConnectors'
import {
  button,
  byLabel,
  click,
  fakeServer,
  find,
  json,
  NEW_PATH,
  openPage,
  pageText,
  SOURCE_ID,
  type,
  until,
} from './testServer'

const FILE_ID = '01950000-0000-7000-8000-0000000000f1'

/** A sheet whose table starts at B3, below a title. */
const preview = {
  sheets: [
    {
      name: 'Orders',
      rows: 5,
      columns: 3,
      head: [
        [null, 'Report', null],
        [null, null, null],
        [null, 'id', 'city'],
        [null, '1', 'Hue'],
        [null, '2', 'Vinh'],
      ],
    },
  ],
  tables: [
    {
      name: 'orders',
      sheet: 'Orders',
      range: { first_row: 3, last_row: 5, first_column: 2, last_column: 3 },
      header_row: 3,
      row_count: 2,
      columns: [
        {
          column: 2,
          name: 'id',
          data_type: 'BIGINT',
          type: { kind: 'integer' },
          invalid_count: 0,
          invalid_examples: [],
        },
      ],
      sample: [],
    },
  ],
}

let server: ReturnType<typeof fakeServer>
let close: (() => void) | undefined
let status = 'uploading'

const state = () => ({
  file_id: FILE_ID,
  name: 'orders.xlsx',
  format: 'excel',
  size: 4,
  piece_bytes: 1024,
  pieces: [],
  status,
})

beforeEach(() => {
  window.localStorage.clear()
  status = 'uploading'
  server = fakeServer(null)
  server.connectors = [excel, sqlite]
  server.answers['POST files'] = () => json(state())
  server.answers[`PUT files/${FILE_ID}/pieces/0`] = () => {
    status = 'uploaded'
    return json(null, 204)
  }
  server.answers[`GET files/${FILE_ID}`] = () =>
    json({ ...state(), preview: status === 'uploaded' ? null : preview })
  server.answers[`POST files/${FILE_ID}/preview`] = () => {
    status = 'previewed'
    return json(state(), 202)
  }
  server.answers[`POST files/${FILE_ID}/import`] = () => {
    status = 'ready'
    return json(state(), 202)
  }
  server.answers[`DELETE files/${FILE_ID}`] = () => json(null, 204)
})

afterEach(() => {
  close?.()
  close = undefined
})

function choose(name: string) {
  const input = find('source-file-input') as HTMLInputElement
  Object.defineProperty(input, 'files', {
    value: [new File(['data'], name)],
    configurable: true,
  })
  input.dispatchEvent(new Event('change', { bubbles: true }))
  flush()
}

const next = () => click(() => find('stepform-next'))

async function openFlow(kind: string, flow: string) {
  close = openPage(`${NEW_PATH}?kind=${kind}`)
  await until(() => find(flow))
}

describe('a file with tables', () => {
  it('shows the layout of a table that does not start in the first cell, and imports it', async () => {
    await openFlow('excel', 'file-flow')
    choose('orders.xlsx')
    await until(() => find('upload-done'))
    await next()
    const grid = await until(() => find('layout-grid'))
    expect(grid.querySelector('caption')?.textContent).toBe(
      'Marked: rows 3 to 5, columns B to C. Row 3 holds the names.',
    )
    await next()
    await until(() => find('source-finish'))
    await click(() => find('stepform-finish'))
    await until(() => find('project-sources-page'))

    const options = {
      delimiter: null,
      encoding: null,
      tables: [
        {
          name: 'orders',
          sheet: 'Orders',
          range: { first_row: 3, last_row: 5, first_column: 2, last_column: 3 },
          header_row: 3,
          columns: [],
        },
      ],
    }
    expect(server.called(`POST files/${FILE_ID}/import`)[0]?.body).toEqual({ options })
    expect(server.called('POST sources')[0]?.body).toEqual({
      name: 'orders',
      kind: 'excel',
      config: { file_id: FILE_ID },
    })
  })

  it('reads again with a corrected range before it goes on', async () => {
    await openFlow('excel', 'file-flow')
    choose('orders.xlsx')
    await until(() => find('upload-done'))
    await next()
    await until(() => find('layout-grid'))
    type(byLabel('Last row'), '4')
    await next()
    await until(() => find('source-finish'))
    const [, second] = server.called(`POST files/${FILE_ID}/preview`)
    expect(second?.body).toMatchObject({
      options: { tables: [{ range: { last_row: 4 } }] },
    })
  })

  it('says why a file could not be read', async () => {
    server.answers[`GET files/${FILE_ID}`] = () =>
      json(
        status === 'uploaded'
          ? state()
          : { ...state(), status: 'failed', error: { code: 'too_many_sheets' } },
      )
    await openFlow('excel', 'file-flow')
    choose('orders.xlsx')
    await until(() => find('upload-done'))
    await next()
    const failed = await until(() => find('file-failed'))
    expect(failed.textContent).toContain('more than 50 sheets')
    expect((find('stepform-next') as HTMLButtonElement).disabled).toBe(true)
  })

  const offline = () =>
    json({ code: 'runner_offline', message_key: 'errors.runner_offline', details: null }, 503)

  /** The next request of this route fails, the ones after it are answered as before. */
  function failOnce(route: string) {
    const usual = server.answers[route]
    server.answers[route] = () => {
      if (usual) server.answers[route] = usual
      return offline()
    }
  }

  const retry = () => click(() => find('file-failed')?.querySelector('button'))
  const nextIsOff = () => (find('stepform-next') as HTMLButtonElement).disabled

  async function toTables() {
    await openFlow('excel', 'file-flow')
    choose('orders.xlsx')
    await until(() => find('upload-done'))
    await next()
  }

  it('reads again on retry when the first reading failed', async () => {
    failOnce(`POST files/${FILE_ID}/preview`)
    await toTables()
    await until(() => find('file-failed'))
    expect(nextIsOff()).toBe(true)

    await retry()

    await until(() => find('layout-grid') && !nextIsOff())
    expect(find('file-failed')).toBeFalsy()
  })

  it('keeps the corrections when a reading after them failed and is retried', async () => {
    await toTables()
    await until(() => find('layout-grid'))
    type(byLabel('Last row'), '4')
    failOnce(`POST files/${FILE_ID}/preview`)
    await next()
    await until(() => find('file-failed'))
    expect(byLabel('Last row')?.value).toBe('4')

    await retry()

    await until(() => server.called(`POST files/${FILE_ID}/preview`).length === 3)
    await until(() => !find('file-failed') && !nextIsOff())
    const last = server.called(`POST files/${FILE_ID}/preview`)[2]
    expect(last?.body).toMatchObject({ options: { tables: [{ range: { last_row: 4 } }] } })
    await next()
    await until(() => find('source-finish'))
  })

  it('reads again on retry when asking for the result failed', async () => {
    const usual = server.answers[`POST files/${FILE_ID}/preview`]
    server.answers[`POST files/${FILE_ID}/preview`] = (call) => {
      if (server.called(`POST files/${FILE_ID}/preview`).length === 1) {
        failOnce(`GET files/${FILE_ID}`)
      }
      return usual?.(call) ?? offline()
    }
    await toTables()
    await until(() => find('file-failed'))

    await retry()

    await until(() => find('layout-grid') && !nextIsOff())
  })

  it('refuses another kind of file before it is sent', async () => {
    await openFlow('excel', 'file-flow')
    choose('orders.xls')
    await until(() => pageText().includes('This file cannot be used.'))
    expect(server.called('POST files')).toHaveLength(0)
  })

  it('cancels an upload and removes it from the runner', async () => {
    server.answers[`PUT files/${FILE_ID}/pieces/0`] = (call) =>
      new Promise<Response>((_, reject) => {
        call.signal.addEventListener('abort', () => reject(call.signal.reason))
      })
    await openFlow('excel', 'file-flow')
    choose('orders.xlsx')
    await until(() => server.called(`PUT files/${FILE_ID}/pieces/0`).length === 1)
    await click(() => button('Cancel upload'))
    await until(() => server.called(`DELETE files/${FILE_ID}`).length === 1)
    expect(find('upload-progress')).toBeFalsy()
    expect((find('stepform-next') as HTMLButtonElement).disabled).toBe(true)
  })
})

describe('a SQLite file', () => {
  it('can be one in the import folder of the runner', async () => {
    server.answers['GET import-files'] = () =>
      json({
        folder_missing: false,
        message: null,
        message_key: null,
        files: [{ path: 'shop/sales.sqlite', size: 2048 }],
        truncated: false,
      })
    await openFlow('sqlite', 'connect-flow')
    expect((find('stepform-next') as HTMLButtonElement).disabled).toBe(true)
    await click(() => byLabel('Use a file in the import folder'))
    await click(() => find('import-folder')?.querySelector('input'))
    await next()
    await until(() => find('test-ok'))
    expect(server.called('POST sources/test')[0]?.body).toEqual({
      kind: 'sqlite',
      config: { path: 'shop/sales.sqlite' },
      sealed_secret: null,
    })
    await next()
    await until(() => find('no-tables'))
    expect(server.called('POST sources')[0]?.body).toMatchObject({
      config: { path: 'shop/sales.sqlite' },
    })
    expect(server.called(`GET sources/${SOURCE_ID}`)).toHaveLength(1)
  })

  it('can be uploaded', async () => {
    await openFlow('sqlite', 'connect-flow')
    choose('sales.db')
    await until(() => find('upload-done'))
    await next()
    await until(() => find('test-ok'))
    expect(server.called('POST sources/test')[0]?.body).toMatchObject({
      config: { file_id: FILE_ID },
    })
  })
})
