import { render } from '@solidjs/web'
import { flush } from 'solid-js'
import { vi } from 'vitest'
import type { WebSocketLike } from '../../api/ws'
import { LiveSocketProvider } from '../../api/wsContext'
import { I18nProvider } from '../../i18n/context'
import type { ChatDetail, ChatTurnDto, ChatTurnStreamEvent } from './api'
import { ChatPane } from './ChatPane'

export const PROJECT_ID = '01950000-0000-7000-8000-0000000000b1'
export const CHAT_ID = '01950000-0000-7000-8000-0000000000d1'

export function makeTurn(overrides: Partial<ChatTurnDto> = {}): ChatTurnDto {
  return {
    id: 'turn-1',
    chat_id: CHAT_ID,
    user_id: 'user-1',
    status: 'running',
    prompt: 'Show revenue',
    answer_text: '',
    ask_prompt: null,
    error_code: null,
    position: 1,
    last_seq: 0,
    created_at: '2026-12-30T10:00:00Z',
    started_at: null,
    finished_at: null,
    steps: [],
    results: [],
    ...overrides,
  }
}

export function chatDetail(turns: ChatTurnDto[]): ChatDetail {
  return {
    chat: {
      id: CHAT_ID,
      project_id: PROJECT_ID,
      dashboard_id: CHAT_ID,
      title: 'Sales',
      created_by: null,
      created_at: '2026-12-30T10:00:00Z',
      updated_at: '2026-12-30T10:00:00Z',
    },
    turns,
  }
}

export function json(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { 'content-type': 'application/json' },
  })
}

export function mockFetch(handler: (request: Request) => Response | Promise<Response>) {
  vi.spyOn(globalThis, 'fetch').mockImplementation(async (input, init) =>
    handler(
      input instanceof Request ? input : new Request(new URL(String(input), location.href), init),
    ),
  )
}

export async function settle() {
  for (let i = 0; i < 5; i++) {
    await new Promise((r) => setTimeout(r, 5))
    flush()
  }
}

export function renderPane() {
  const sockets: WebSocketLike[] = []
  const createWebSocket = () => {
    const socket: WebSocketLike = {
      readyState: 1,
      onopen: null,
      onclose: null,
      onerror: null,
      onmessage: null,
      send: () => {},
      close: () => {},
    }
    sockets.push(socket)
    queueMicrotask(() => socket.onopen?.(new Event('open')))
    return socket
  }
  const dispose = render(
    () => (
      <I18nProvider>
        <LiveSocketProvider
          options={{ createWebSocket, reconnect: { baseDelayMs: 1, maxDelayMs: 1 } }}
        >
          <ChatPane
            projectId={PROJECT_ID}
            chatId={CHAT_ID}
            hasRunner
            runnerOnline
            sourcesCount={1}
          />
        </LiveSocketProvider>
      </I18nProvider>
    ),
    document.body,
  )
  return {
    dispose,
    drop: () => sockets.at(-1)?.onclose?.(new CloseEvent('close')),
    emit: (seq: number, event: ChatTurnStreamEvent) => {
      const message = {
        type: 'chat_turn_event',
        project_id: PROJECT_ID,
        chat_id: CHAT_ID,
        turn_id: 'turn-1',
        seq,
        event,
      }
      sockets.at(-1)?.onmessage?.(new MessageEvent('message', { data: JSON.stringify(message) }))
      flush()
    },
  }
}
