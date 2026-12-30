import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { LiveSocketProvider } from '../../api/wsContext'
import { I18nProvider } from '../../i18n/context'
import type { ChatDetail, ChatTurnDto } from './api'
import { ChatPane } from './ChatPane'

const PROJECT_ID = '01950000-0000-7000-8000-0000000000b1'
const CHAT_ID = '01950000-0000-7000-8000-0000000000d1'

function makeTurn(index: number, overrides: Partial<ChatTurnDto> = {}): ChatTurnDto {
  return {
    id: `turn-${index}`,
    chat_id: CHAT_ID,
    user_id: 'user-1',
    status: 'succeeded',
    prompt: `Question ${index}`,
    answer_text: `Answer ${index}`,
    ask_prompt: null,
    error_code: null,
    position: index,
    last_seq: 1,
    created_at: '2026-12-30T10:00:00Z',
    started_at: '2026-12-30T10:00:01Z',
    finished_at: '2026-12-30T10:00:02Z',
    steps: [],
    results: [],
    ...overrides,
  }
}

function mockDetailFetch(detail: ChatDetail) {
  vi.spyOn(globalThis, 'fetch').mockImplementation(async (input) => {
    const url =
      typeof input === 'string' ? input : input instanceof Request ? input.url : String(input)
    if (url.includes(`/chats/${CHAT_ID}`)) {
      return new Response(JSON.stringify(detail), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      })
    }
    return new Response('{}', { status: 200, headers: { 'content-type': 'application/json' } })
  })
}

async function settleAsync() {
  await Promise.resolve()
  await Promise.resolve()
  await new Promise((r) => setTimeout(r, 0))
  flush()
}

describe('ChatPane', () => {
  afterEach(() => {
    document.body.innerHTML = ''
    vi.restoreAllMocks()
  })

  it('shows setup states for no runner, offline runner, no AI login, and no source', async () => {
    const baseDetail: ChatDetail = {
      chat: {
        id: CHAT_ID,
        project_id: PROJECT_ID,
        dashboard_id: CHAT_ID,
        title: 'New dashboard',
        created_by: null,
        created_at: '2026-12-30T10:00:00Z',
        updated_at: '2026-12-30T10:00:00Z',
      },
      turns: [],
    }
    mockDetailFetch(baseDetail)

    // 1. No runner
    const dispose1 = render(
      () => (
        <I18nProvider>
          <LiveSocketProvider>
            <ChatPane
              projectId={PROJECT_ID}
              chatId={CHAT_ID}
              hasRunner={false}
              runnerOnline={false}
              sourcesCount={0}
            />
          </LiveSocketProvider>
        </I18nProvider>
      ),
      document.body,
    )
    await settleAsync()
    expect(document.querySelector('[data-testid="setup-no-runner"]')).not.toBeNull()
    dispose1()
    document.body.innerHTML = ''

    // 2. Offline runner
    const dispose2 = render(
      () => (
        <I18nProvider>
          <LiveSocketProvider>
            <ChatPane
              projectId={PROJECT_ID}
              chatId={CHAT_ID}
              hasRunner={true}
              runnerOnline={false}
              sourcesCount={1}
            />
          </LiveSocketProvider>
        </I18nProvider>
      ),
      document.body,
    )
    await settleAsync()
    expect(document.querySelector('[data-testid="setup-offline-runner"]')).not.toBeNull()
    dispose2()
    document.body.innerHTML = ''

    // 3. No AI login
    const dispose3 = render(
      () => (
        <I18nProvider>
          <LiveSocketProvider>
            <ChatPane
              projectId={PROJECT_ID}
              chatId={CHAT_ID}
              hasRunner={true}
              runnerOnline={true}
              sourcesCount={1}
              agent={{
                agent: 'claude',
                state: 'not_logged_in',
                version: '1.0.0',
                minimum_version: null,
                login_method: null,
                login_ends_at: null,
                ends_soon: false,
              }}
            />
          </LiveSocketProvider>
        </I18nProvider>
      ),
      document.body,
    )
    await settleAsync()
    expect(document.querySelector('[data-testid="setup-no-ai-login"]')).not.toBeNull()
    dispose3()
    document.body.innerHTML = ''

    // 4. No source
    const dispose4 = render(
      () => (
        <I18nProvider>
          <LiveSocketProvider>
            <ChatPane
              projectId={PROJECT_ID}
              chatId={CHAT_ID}
              hasRunner={true}
              runnerOnline={true}
              sourcesCount={0}
            />
          </LiveSocketProvider>
        </I18nProvider>
      ),
      document.body,
    )
    await settleAsync()
    expect(document.querySelector('[data-testid="setup-no-source"]')).not.toBeNull()
    dispose4()
  })

  it('keeps step SQL closed by default and toggles open on click', async () => {
    mockDetailFetch({
      chat: {
        id: CHAT_ID,
        project_id: PROJECT_ID,
        dashboard_id: CHAT_ID,
        title: 'Sales',
        created_by: null,
        created_at: '2026-12-30T10:00:00Z',
        updated_at: '2026-12-30T10:00:00Z',
      },
      turns: [
        makeTurn(1, {
          steps: [
            {
              id: 's1',
              turn_id: 'turn-1',
              seq: 1,
              call_id: 'c1',
              tool: 'run_query',
              input: {},
              ok: true,
              sql: 'SELECT sum(total) FROM orders',
              run_id: null,
              created_at: '2026-12-30T10:00:01Z',
            },
          ],
        }),
      ],
    })

    const dispose = render(
      () => (
        <I18nProvider>
          <LiveSocketProvider>
            <ChatPane
              projectId={PROJECT_ID}
              chatId={CHAT_ID}
              hasRunner={true}
              runnerOnline={true}
              sourcesCount={1}
            />
          </LiveSocketProvider>
        </I18nProvider>
      ),
      document.body,
    )
    await settleAsync()

    expect(document.querySelector('[data-testid="step-sql-code"]')).toBeNull()
    const toggle = document.querySelector<HTMLButtonElement>('[data-testid="step-sql-toggle"]')
    toggle?.click()
    flush()
    expect(document.querySelector('[data-testid="step-sql-code"]')?.textContent).toContain(
      'SELECT sum(total) FROM orders',
    )
    dispose()
  })

  it('virtualizes a 200-message chat so only a window of turns is mounted', async () => {
    const turns = Array.from({ length: 200 }, (_, i) => makeTurn(i + 1))
    mockDetailFetch({
      chat: {
        id: CHAT_ID,
        project_id: PROJECT_ID,
        dashboard_id: CHAT_ID,
        title: 'Long chat',
        created_by: null,
        created_at: '2026-12-30T10:00:00Z',
        updated_at: '2026-12-30T10:00:00Z',
      },
      turns,
    })

    const dispose = render(
      () => (
        <I18nProvider>
          <LiveSocketProvider>
            <ChatPane
              projectId={PROJECT_ID}
              chatId={CHAT_ID}
              hasRunner={true}
              runnerOnline={true}
              sourcesCount={1}
            />
          </LiveSocketProvider>
        </I18nProvider>
      ),
      document.body,
    )
    await settleAsync()

    const mounted = document.querySelectorAll('[data-testid="chat-turn"]')
    expect(mounted.length).toBeGreaterThan(0)
    expect(mounted.length).toBeLessThan(40)
    dispose()
  })
})
