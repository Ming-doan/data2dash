import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from 'vitest'
import { documentNav, parseOAuthHash } from './oauth/sourceOAuth'
import { connector, field } from './testConnectors'
import { testRunnerKeys } from './testRunnerKeys'
import {
  click,
  fakeServer,
  find,
  json,
  NEW_PATH,
  openPage,
  PROJECT_ID,
  SOURCE_ID,
  until,
} from './testServer'

const googleSheets = connector('google_sheets', {
  category: 'cloud',
  dialect: 'duckdb',
  hierarchy: 'table_only',
  fields: [
    field('spreadsheet_id', { required: true }),
    field('refresh_interval_minutes', { kind: 'number', group: 'advanced', default_value: 60 }),
    field('oauth_token', {
      group: 'authentication',
      kind: 'password',
      required: true,
      secret: true,
    }),
  ],
  oauth: { provider: 'google', picker: true },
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
  server.connectors = [googleSheets]
  server.answers['GET sources/oauth/google'] = () =>
    json({ configured: true, picker_key: 'fake-picker-key', app_id: '123456' })
  server.answers['POST sources/oauth/google/start'] = () =>
    json({ url: 'https://accounts.google.com/o/oauth2/v2/auth?state=abc' })
})

afterEach(() => {
  close?.()
  close = undefined
  window.location.hash = ''
  vi.restoreAllMocks()
})

describe('Google Sheets source flow', () => {
  it('connects Google, opens Picker, tests, and saves without exposing tokens', async () => {
    const fakeSealed = {
      version: 1,
      enc: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
      ciphertext: 'Y2lwaGVydGV4dA==',
    }
    const fakePickerToken = 'ya29.fake-picker-token-must-not-leak'

    vi.spyOn(window, 'open').mockImplementation(() => {
      queueMicrotask(() => {
        window.dispatchEvent(
          new MessageEvent('message', {
            origin: window.location.origin,
            data: {
              type: 'd2d_source_oauth',
              provider: 'google',
              projectId: PROJECT_ID,
              kind: 'google_sheets',
              sealedSecret: fakeSealed,
              pickerToken: fakePickerToken,
            },
          }),
        )
      })
      return { closed: false } as Window
    })

    // Mock Google Picker global before clicking "Choose a Google Sheet".
    ;(window as unknown as { google: unknown }).google = {
      picker: {
        Action: { PICKED: 'picked', CANCEL: 'cancel' },
        ViewId: { SPREADSHEETS: 'spreadsheets' },
        DocsView: class {
          setMimeTypes() {
            return this
          }
        },
        PickerBuilder: class {
          private cb: ((data: unknown) => void) | undefined
          setDeveloperKey() {
            return this
          }
          setOAuthToken() {
            return this
          }
          setOrigin() {
            return this
          }
          setAppId() {
            return this
          }
          addView() {
            return this
          }
          setCallback(cb: (data: unknown) => void) {
            this.cb = cb
            return this
          }
          build() {
            return {
              setVisible: () => {
                this.cb?.({
                  action: 'picked',
                  docs: [{ id: 'sheet_12345', name: 'Revenue 2026' }],
                })
              },
            }
          }
        },
      },
    }

    close = openPage(`${NEW_PATH}?kind=google_sheets`)
    await until(() => find('oauth-panel'))
    await click(() => find('oauth-connect'))
    await until(() => find('oauth-connected'))
    await click(() => find('open-google-picker'))
    await until(() => find('picked-sheet'))
    expect(find('picked-sheet')?.textContent).toContain('Revenue 2026 (sheet_12345)')

    // Next -> Test -> Save -> Tables -> Finish
    await click(() => find('stepform-next'))
    await until(() => find('test-ok'))
    await click(() => find('stepform-next'))
    await until(() => find('no-tables'))
    await click(() => find('stepform-next'))
    await until(() => find('source-finish'))
    await click(() => find('stepform-finish'))

    await until(() => server.called('POST sources').length === 1)
    const createdCall = server.called('POST sources')[0]
    expect(createdCall?.body).toMatchObject({
      name: 'Revenue 2026',
      kind: 'google_sheets',
      config: { spreadsheet_id: 'sheet_12345', refresh_interval_minutes: 60 },
      sealed_secret: fakeSealed,
    })
    expect(server.sent()).not.toContain(fakePickerToken)
  })

  it('offers Reconnect on the sources list when Google access was removed', async () => {
    const fakeSealed = {
      version: 1,
      enc: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
      ciphertext: 'cmVjb25uZWN0ZWQ=',
    }
    server.sources = [
      {
        id: SOURCE_ID,
        project_id: PROJECT_ID,
        runner_id: '01950000-0000-7000-8000-0000000000a1',
        name: 'Company Sales',
        kind: 'google_sheets',
        config: { spreadsheet_id: 'sheet_12345' },
        warnings: [],
        discovery_status: 'failed',
        discovery_error_code: 'source_auth_failed',
        last_discovered_at: null,
        created_at: '2026-12-29T10:00:00Z',
        updated_at: '2026-12-29T10:00:00Z',
      },
    ]
    server.answers[`PATCH sources/${SOURCE_ID}`] = () => json(server.sources[0])
    server.answers[`POST sources/${SOURCE_ID}/refresh`] = () => json(null, 202)

    vi.spyOn(window, 'open').mockImplementation(() => {
      queueMicrotask(() => {
        window.dispatchEvent(
          new MessageEvent('message', {
            origin: window.location.origin,
            data: {
              type: 'd2d_source_oauth',
              provider: 'google',
              projectId: PROJECT_ID,
              kind: 'google_sheets',
              sourceId: SOURCE_ID,
              sealedSecret: fakeSealed,
            },
          }),
        )
      })
      return { closed: false } as Window
    })

    close = openPage(`/projects/${PROJECT_ID}/sources`)
    await until(() => find('source-auth-error'))
    expect(find('repick-sheet')).toBeTruthy()
    await click(() => find('reconnect-source'))
    await until(() => server.called(`PATCH sources/${SOURCE_ID}`).length === 1)
    await until(() => server.called(`POST sources/${SOURCE_ID}/refresh`).length === 1)
    expect(server.called('POST sources/oauth/google/start')[0]?.body).toMatchObject({
      kind: 'google_sheets',
      source_id: SOURCE_ID,
      picker: false,
    })
  })

  it('keeps Google Picker enabled when re-picking a sheet for an existing failed source', async () => {
    const fakeSealed = {
      version: 1,
      enc: 'AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=',
      ciphertext: 'cmVwaWNrZWQ=',
    }
    const fakePickerToken = 'ya29.fake-repick-token'
    server.sources = [
      {
        id: SOURCE_ID,
        project_id: PROJECT_ID,
        runner_id: '01950000-0000-7000-8000-0000000000a1',
        name: 'Company Sales',
        kind: 'google_sheets',
        config: { spreadsheet_id: 'old_sheet', refresh_interval_minutes: 60 },
        warnings: [],
        discovery_status: 'failed',
        discovery_error_code: 'source_permission_denied',
        last_discovered_at: null,
        created_at: '2026-12-29T10:00:00Z',
        updated_at: '2026-12-29T10:00:00Z',
      },
    ]
    server.answers[`PATCH sources/${SOURCE_ID}`] = () => json(server.sources[0])
    server.answers[`POST sources/${SOURCE_ID}/refresh`] = () => json(null, 202)

    vi.spyOn(window, 'open').mockImplementation(() => {
      queueMicrotask(() => {
        window.dispatchEvent(
          new MessageEvent('message', {
            origin: window.location.origin,
            data: {
              type: 'd2d_source_oauth',
              provider: 'google',
              projectId: PROJECT_ID,
              kind: 'google_sheets',
              sourceId: SOURCE_ID,
              sealedSecret: fakeSealed,
              pickerToken: fakePickerToken,
            },
          }),
        )
      })
      return { closed: false } as Window
    })
    ;(window as unknown as { google: unknown }).google = {
      picker: {
        Action: { PICKED: 'picked', CANCEL: 'cancel' },
        ViewId: { SPREADSHEETS: 'spreadsheets' },
        DocsView: class {
          setMimeTypes() {
            return this
          }
        },
        PickerBuilder: class {
          private cb: ((data: unknown) => void) | undefined
          setDeveloperKey() {
            return this
          }
          setOAuthToken() {
            return this
          }
          setOrigin() {
            return this
          }
          setAppId() {
            return this
          }
          addView() {
            return this
          }
          setCallback(cb: (data: unknown) => void) {
            this.cb = cb
            return this
          }
          build() {
            return {
              setVisible: () => {
                this.cb?.({
                  action: 'picked',
                  docs: [{ id: 'sheet_repicked_999', name: 'Updated Sheet' }],
                })
              },
            }
          }
        },
      },
    }

    close = openPage(`${NEW_PATH}?kind=google_sheets&source=${SOURCE_ID}`)
    await until(() => find('oauth-panel'))
    await click(() => find('oauth-connect'))
    await until(() => find('oauth-connected'))

    const startCall = server.called('POST sources/oauth/google/start')[0]
    expect(startCall?.body).toMatchObject({
      kind: 'google_sheets',
      source_id: SOURCE_ID,
      picker: true,
    })

    const pickerBtn = find('open-google-picker') as HTMLButtonElement
    expect(pickerBtn.disabled).toBe(false)
    await click(() => pickerBtn)
    await until(() => find('picked-sheet')?.textContent?.includes('sheet_repicked_999'))

    await click(() => find('stepform-next'))
    await until(() => find('test-ok'))
    await click(() => find('stepform-next'))
    await until(() => find('no-tables'))
    await click(() => find('stepform-next'))
    await until(() => find('source-finish'))
    await click(() => find('stepform-finish'))

    await until(() => server.called(`PATCH sources/${SOURCE_ID}`).length === 1)
    expect(server.called(`PATCH sources/${SOURCE_ID}`)[0]?.body).toMatchObject({
      config: { spreadsheet_id: 'sheet_repicked_999', refresh_interval_minutes: 60 },
      sealed_secret: fakeSealed,
    })
  })

  it('uses a full document navigation on popup-blocked Picker callback and rejects unsafe next paths', async () => {
    expect(
      parseOAuthHash(
        `#provider=google&project_id=${PROJECT_ID}&kind=google_sheets&next=${encodeURIComponent('//evil.example/steal')}`,
      )?.next,
    ).toBeUndefined()
    expect(
      parseOAuthHash(
        `#provider=google&project_id=${PROJECT_ID}&kind=google_sheets&next=${encodeURIComponent('/\\evil.example/steal')}`,
      )?.next,
    ).toBeUndefined()

    const replaceSpy = vi.spyOn(documentNav, 'replace').mockImplementation(() => undefined)
    window.history.replaceState(null, '', '/sources/oauth/callback')
    window.location.hash = `#provider=google&project_id=${PROJECT_ID}&kind=google_sheets&next=${encodeURIComponent(`${NEW_PATH}?kind=google_sheets`)}`

    close = openPage(
      `/sources/oauth/callback#provider=google&project_id=${PROJECT_ID}&kind=google_sheets&next=${encodeURIComponent(`${NEW_PATH}?kind=google_sheets`)}`,
    )
    await until(() => replaceSpy.mock.calls.length === 1)
    expect(replaceSpy).toHaveBeenCalledWith(`${NEW_PATH}?kind=google_sheets`)
  })
})
