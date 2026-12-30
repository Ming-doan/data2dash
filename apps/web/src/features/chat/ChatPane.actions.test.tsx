import { flush } from 'solid-js'
import { afterEach, describe, expect, it, vi } from 'vitest'
import type { ChatTurnDto } from './api'
import { chatDetail, json, makeTurn, mockFetch, renderPane, settle } from './testSupport'

async function openPaneWithFailingActions(turn: ChatTurnDto) {
  mockFetch((request) => {
    if (request.method !== 'GET') {
      const error = { code: 'runner_offline', message_key: 'errors.runner_offline', details: null }
      return json(error, 409)
    }
    return request.url.includes('/events')
      ? json({ status: turn.status, last_seq: 0, events: [] })
      : json(chatDetail([turn]))
  })
  const pane = renderPane()
  await settle()
  return pane
}

const click = async (testId: string) => {
  document.querySelector<HTMLButtonElement>(`[data-testid="${testId}"]`)!.click()
  flush()
  await settle()
}

const actionError = () => document.querySelector('[data-testid="turn-action-error"]')

describe('ChatPane actions', () => {
  afterEach(() => {
    document.body.innerHTML = ''
    vi.restoreAllMocks()
  })

  it.each([
    ['retry', 'failed', 'turn-retry-button'],
    ['stop', 'running', 'turn-stop-button'],
    ['stop from the composer', 'running', 'chat-stop'],
  ] as const)('shows why %s failed', async (_, status, button) => {
    const pane = await openPaneWithFailingActions(makeTurn({ status }))
    await click(button)
    expect(actionError()?.textContent).toBeTruthy()
    pane.dispose()
  })

  it('keeps the typed answer when sending it fails', async () => {
    const pane = await openPaneWithFailingActions(
      makeTurn({ status: 'waiting_user', ask_prompt: { question: 'Which region?' } }),
    )
    const input = document.querySelector<HTMLInputElement>('[data-testid="ask-user-card"] input')!
    input.value = 'North'
    input.dispatchEvent(new Event('input', { bubbles: true }))
    flush()
    await click('ask-user-submit')

    expect(actionError()?.textContent).toBeTruthy()
    expect(input.value).toBe('North')
    pane.dispose()
  })
})
