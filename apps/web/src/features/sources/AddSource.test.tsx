import { flush } from 'solid-js'
import { afterEach, beforeAll, beforeEach, describe, expect, it } from 'vitest'
import { connector, field, postgres } from './testConnectors'
import { testRunnerKeys } from './testRunnerKeys'
import {
  button,
  byLabel,
  click,
  fakeServer,
  find,
  input,
  json,
  NEW_PATH,
  openPage,
  PROJECT_ID,
  pageText,
  passed,
  SOURCE_ID,
  type,
  until,
} from './testServer'

const PASSWORD = 'Sw0rd-only-for-this-test'

/** A connector that the web app knows nothing about: no code and no text of its own. */
const madeUp = connector('acme_warehouse', {
  fields: [
    field('endpoint', { required: true, destination: true, label_key: 'made.up.endpoint' }),
    field('shards', {
      kind: 'number',
      validation: { min: 1, max: 9, max_length: null, pattern: null },
    }),
    field('api_token', {
      group: 'authentication',
      kind: 'password',
      required: true,
      secret: true,
    }),
    field('region', {
      kind: 'select',
      default_value: 'north',
      options: [{ value: 'north', label_key: 'made.up.north' }],
    }),
    field('compress', { kind: 'boolean', default_value: true }),
    field('notes', { kind: 'textarea', group: 'advanced' }),
  ],
  presets: [{ id: 'small', label_key: 'made.up.small', defaults: { shards: 3 } }],
})

let runner: Awaited<ReturnType<typeof testRunnerKeys>>
let server: ReturnType<typeof fakeServer>
let close: (() => void) | undefined

beforeAll(async () => {
  runner = await testRunnerKeys()
})

beforeEach(() => {
  window.localStorage.clear()
  window.sessionStorage.clear()
  server = fakeServer(runner.keys)
  server.connectors = [madeUp, postgres]
})

afterEach(() => {
  close?.()
  close = undefined
})

const next = () => click(() => find('stepform-next'))
const back = () => click(() => button('Previous'))

async function openForm(kind: string) {
  close = openPage(`${NEW_PATH}?kind=${kind}`)
  await until(() => find('connect-flow'))
}

async function fillPostgres() {
  await openForm('postgres')
  type(input('host'), 'db.example.com')
  type(input('username'), 'reader')
  type(input('password'), PASSWORD)
}

function expectNoLeak(secret: string) {
  expect(server.sent()).not.toContain(secret)
  expect(JSON.stringify(window.localStorage)).not.toContain(secret)
  expect(JSON.stringify(window.sessionStorage)).not.toContain(secret)
  expect(pageText()).not.toContain(secret)
}

describe('the grid of sources', () => {
  it('shows what the runner offers and narrows it by a search', async () => {
    close = openPage(NEW_PATH)
    await until(() => find('connector-postgres'))
    expect(find('connector-acme_warehouse')).toBeTruthy()
    expect(find('passwords-stay')?.textContent).toContain('Passwords stay on your runner')

    type(byLabel('Search sources'), 'postgre')
    expect(find('connector-postgres')).toBeTruthy()
    expect(find('connector-acme_warehouse')).toBeFalsy()
    type(byLabel('Search sources'), 'nothing like this')
    expect(pageText()).toContain('No source matches your search.')
  })

  it('is only for who may change sources', async () => {
    server.role = 'editor'
    close = openPage(NEW_PATH)
    await until(() => find('add-source-forbidden'))
    expect(server.called('GET connectors')).toHaveLength(0)
  })

  it('reports a failed read with a retry', async () => {
    let fails = true
    server.answers['GET connectors'] = () =>
      fails
        ? json({ code: 'runner_offline', message_key: 'errors.runner_offline' }, 503)
        : json([postgres])
    close = openPage(NEW_PATH)
    await until(() => find('load-error'))
    expect(find('connector-postgres')).toBeFalsy()
    fails = false
    await click(() => button('Retry'))
    await until(() => find('connector-postgres'))
  })
})

describe('the form of a connector', () => {
  it('is made from the descriptor alone, and seals the secrets with the settings', async () => {
    await openForm('acme_warehouse')
    expect((find('stepform-next') as HTMLButtonElement).disabled).toBe(true)
    type(input('endpoint'), 'warehouse.example.com')
    await click(() => button('small'))
    expect(input('endpoint')?.value).toBe('warehouse.example.com')
    expect(input('shards')?.value).toBe('3')
    type(input('shards'), '12')
    expect((find('stepform-next') as HTMLButtonElement).disabled).toBe(true)
    expect(pageText()).toContain('At most 9.')
    type(input('shards'), '2')
    type(input('api_token'), PASSWORD)
    expect(input('api_token')?.type).toBe('password')
    await next()
    await until(() => find('test-ok'))

    const [test] = server.called('POST sources/test')
    const body = test?.body as { config: unknown; sealed_secret: never; kind: string }
    expect(body.kind).toBe('acme_warehouse')
    expect(body.config).toEqual({
      endpoint: 'warehouse.example.com',
      shards: 2,
      region: 'north',
      compress: true,
    })
    const sealed = await runner.open(body.sealed_secret, PROJECT_ID, 'acme_warehouse')
    expect(sealed).toEqual({
      secrets: { api_token: PASSWORD },
      destination: { endpoint: 'warehouse.example.com' },
    })
    expectNoLeak(PASSWORD)
  })

  it('keeps what was typed after a step back, except the password', async () => {
    await fillPostgres()
    await next()
    await until(() => find('test-ok'))
    await back()
    await until(() => input('host'))
    expect(input('host')?.value).toBe('db.example.com')
    expect(input('username')?.value).toBe('reader')
    expect(input('password')?.value).toBe('')
    expect((find('stepform-next') as HTMLButtonElement).disabled).toBe(true)
  })

  it('takes a password that was pasted in another field nowhere', async () => {
    await fillPostgres()
    type(input('host'), `postgres://u:${PASSWORD}@db.example.com`)
    expect((find('stepform-next') as HTMLButtonElement).disabled).toBe(true)
    expect(pageText()).toContain('A password goes only in the password field.')
    expect(server.called('POST sources/test')).toHaveLength(0)
  })

  it('fills itself from a pasted URL, whose password leaves the text', async () => {
    await openForm('postgres')
    const box = find('connection-url') as HTMLInputElement
    const paste = new Event('paste', { bubbles: true, cancelable: true })
    Object.defineProperty(paste, 'clipboardData', {
      value: { getData: () => `postgres://reader:${PASSWORD}@db.example.com:6543/shop` },
    })
    box.dispatchEvent(paste)
    flush()

    expect(box.value).toBe('postgres://reader@db.example.com:6543/shop')
    expect(input('host')?.value).toBe('db.example.com')
    expect(input('port')?.value).toBe('6543')
    expect(input('database')?.value).toBe('shop')
    expect(input('username')?.value).toBe('reader')
    expect(input('password')?.value).toBe(PASSWORD)
    await next()
    await until(() => find('test-ok'))
    expectNoLeak(PASSWORD)
  })

  it('shows the SQL for a user that can only read', async () => {
    await openForm('postgres')
    expect(find('read-only-sql')?.textContent).toBe('CREATE ROLE data2dash_reader WITH LOGIN;')
    expect(button('Copy SQL')).toBeTruthy()
  })
})

describe('the connection test', () => {
  it('says which part failed and what to do, never the text of the database', async () => {
    server.answers['POST sources/test'] = () =>
      json({
        ok: false,
        server_version: null,
        latency_ms: null,
        warnings: [],
        error: {
          code: 'authentication_failed',
          message: 'FATAL: raw text of the server',
          hint_key: null,
          position: null,
        },
      })
    await fillPostgres()
    await next()
    const failed = await until(() => find('test-failed'))
    expect(failed.textContent).toContain('The test failed: login')
    expect(failed.textContent).toContain('Go back and type them again.')
    expect(pageText()).not.toContain('raw text of the server')
    expect((find('stepform-next') as HTMLButtonElement).disabled).toBe(true)
  })

  it.each([
    ['dns_failed', 'server name', 'Check the spelling.'],
    ['network_unreachable', 'network and port', 'Check the server name and the port'],
    ['tls_error', 'encryption (TLS)', 'Check that the server offers TLS'],
    ['database_not_found', 'database', 'Check the name.'],
    ['permission_denied', 'rights', 'Give it the right to connect and to read'],
  ])('names the part and the fix of %s', async (code, part, fix) => {
    server.answers['POST sources/test'] = () =>
      json({
        ok: false,
        server_version: null,
        latency_ms: null,
        warnings: [],
        error: { code, message: 'raw text of the server', hint_key: null, position: null },
      })
    await fillPostgres()
    await next()
    const failed = await until(() => find('test-failed'))
    expect(failed.textContent).toContain(`The test failed: ${part}`)
    expect(failed.textContent).toContain(fix)
    expect(pageText()).not.toContain('raw text of the server')
  })

  it('can be cancelled, and run again with the same sealed password', async () => {
    let hang = true
    server.answers['POST sources/test'] = (call) =>
      hang
        ? new Promise<Response>((_, reject) => {
            call.signal.addEventListener('abort', () => reject(call.signal.reason))
          })
        : json(passed)
    await fillPostgres()
    await next()
    await click(() => button('Cancel test'))
    await until(() => pageText().includes('The test was cancelled.'))
    expect(server.called('POST sources/test')[0]?.signal.aborted).toBe(true)

    hang = false
    await click(() => button('Test again'))
    await until(() => find('test-ok'))
    const [first, second] = server.called('POST sources/test')
    expect(second?.body).toEqual(first?.body)
  })

  it('reports a runner that went away in the middle', async () => {
    server.answers['POST sources/test'] = () =>
      json({ code: 'runner_offline', message_key: 'errors.runner_offline' }, 503)
    await fillPostgres()
    server.runnerStatus = 'offline'
    await next()
    const failed = await until(() => find('test-failed'))
    expect(failed.textContent).toContain('The test failed: request')
    expect(failed.textContent).toContain('runner is offline')
  })

  it('shows a runner that is offline, and what it means', async () => {
    server.runnerStatus = 'offline'
    await openForm('postgres')
    const notice = await until(() => find('source-runner-offline'))
    expect(notice.textContent).toContain('data2dash start')
    expect(notice.textContent).toContain('a connection cannot be tested')
  })

  it('shows each warning with what to do, before and at the finish', async () => {
    server.answers['POST sources/test'] = () =>
      json({
        ...passed,
        warnings: [
          {
            code: 'write_rights',
            severity: 'warning',
            message_key: 'warnings.write_rights',
            details: null,
          },
          {
            code: 'tls_disabled',
            severity: 'warning',
            message_key: 'warnings.tls_disabled',
            details: null,
          },
        ],
      })
    await fillPostgres()
    await next()
    await until(() => find('test-ok'))
    const warned = () => {
      expect(pageText()).toContain('This database user can change data.')
      expect(pageText()).toContain('Make a user that can only read')
      expect(pageText()).toContain('TLS is off.')
      expect(pageText()).toContain('is not encrypted')
    }
    warned()
    await next()
    await until(() => find('no-tables'))
    await next()
    await until(() => find('source-finish'))
    warned()
  })
})

describe('the tables', () => {
  const schemas = Array.from({ length: 10 }, (_, index) => ({
    id: `schema-${index}`,
    database_name: 'shop',
    schema_name: `area_${index}`,
  }))
  const tables = schemas.flatMap((schema) =>
    Array.from({ length: 500 }, (_, index) => ({
      id: `${schema.id}-table-${index}`,
      schema_id: schema.id,
      name: `table_${index}`,
      kind: 'table',
    })),
  )

  it('keeps only the rows in view of 5,000 tables, and saves the choice', async () => {
    server.answers[`GET sources/${SOURCE_ID}/selection`] = () => json({ schemas, tables })
    await fillPostgres()
    await next()
    await until(() => find('test-ok'))
    await next()
    const chooser = await until(() => find('table-chooser'))
    expect(chooser.querySelectorAll('li').length).toBeLessThan(40)
    expect(find('table-count')?.textContent).toContain('5000 of 5000')

    type(byLabel('Search schemas and tables'), 'area_3.table_49')
    await until(() => chooser.querySelectorAll('li').length < 20)
    await click(() => button('Clear all shown'))
    // table_49 and table_490 to table_499.
    expect(find('table-count')?.textContent).toContain('4989 of 5000')

    await next()
    await click(() => find('stepform-finish'))
    const [saved] = await until(() => {
      const calls = server.called(`PUT sources/${SOURCE_ID}/selection`)
      return calls.length > 0 && calls
    })
    const body = saved?.body as { schema_ids: string[]; table_ids: string[] }
    expect(body.schema_ids).toHaveLength(9)
    expect(body.schema_ids).not.toContain('schema-3')
    expect(body.table_ids).toHaveLength(489)
    await until(() => find('project-sources-page'))
  })

  it('stores no choice when every table stays', async () => {
    server.answers[`GET sources/${SOURCE_ID}/selection`] = () =>
      json({ schemas: schemas.slice(0, 1), tables: tables.slice(0, 3) })
    await fillPostgres()
    await next()
    await until(() => find('test-ok'))
    await next()
    await until(() => find('table-chooser'))
    await next()
    await click(() => find('stepform-finish'))
    await until(() => find('project-sources-page'))
    expect(server.called(`PUT sources/${SOURCE_ID}/selection`)).toHaveLength(0)
    expectNoLeak(PASSWORD)
  })
})

describe('the chosen tables after a step back', () => {
  const schema = { id: 'schema-0', database_name: 'shop', schema_name: 'public' }
  const tables = ['orders', 'users'].map((name) => ({
    id: `table-${name}`,
    schema_id: schema.id,
    name,
    kind: 'table',
  }))
  const count = () => find('table-count')?.textContent ?? ''

  async function clearOne() {
    server.answers[`GET sources/${SOURCE_ID}/selection`] = () => json({ schemas: [schema], tables })
    await fillPostgres()
    await next()
    await until(() => find('test-ok'))
    await next()
    await until(() => find('table-chooser'))
    type(byLabel('Search schemas and tables'), 'users')
    await click(() => button('Clear all shown'))
    expect(count()).toContain('1 of 2')
  }

  async function forward(steps: number) {
    for (let step = 0; step < steps; step++) {
      await next()
      await until(() => find(step === steps - 1 ? 'table-chooser' : 'test-ok'))
    }
  }

  it('are all chosen again when other settings are saved', async () => {
    await clearOne()
    await back()
    await back()
    type(input('host'), 'other.example.com')
    type(input('password'), PASSWORD)

    await forward(2)

    await until(() => count().includes('2 of 2'))
  })

  it('stay as they were when nothing changed', async () => {
    await clearOne()
    await back()
    await forward(1)
    expect(count()).toContain('1 of 2')

    // The password has to be typed again, which changes nothing about the database.
    await back()
    await back()
    type(input('password'), PASSWORD)
    await forward(2)
    await until(() => count().includes('1 of 2'))
  })
})

describe('the sources page', () => {
  const path = `/projects/${PROJECT_ID}/sources`

  it('offers to add a source only to the owner', async () => {
    server.role = 'editor'
    close = openPage(path)
    await until(() => pageText().includes('No sources yet'))
    expect(find('add-source')).toBeFalsy()
  })

  it('tells a viewer that the sources are not for them', async () => {
    server.role = 'viewer'
    close = openPage(path)
    await until(() => find('sources-not-allowed'))
    expect(server.called('GET sources')).toHaveLength(0)
  })

  it('shows a failed read as an error, not as an empty list', async () => {
    server.answers['GET sources'] = () =>
      json({ code: 'internal_error', message_key: 'errors.internal_error' }, 500)
    close = openPage(path)
    await until(() => find('load-error'))
    expect(pageText()).not.toContain('No sources yet')
  })
})
