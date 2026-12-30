import { describe, expect, it } from 'vitest'
import type { ChatTurnDto } from './api'
import { applyTurnEvent } from './createChatStream'

function makeTurn(overrides: Partial<ChatTurnDto> = {}): ChatTurnDto {
  return {
    id: 'turn-1',
    chat_id: 'chat-1',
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

describe('applyTurnEvent', () => {
  it('deduplicates events by seq and accumulates text blocks in order', () => {
    const blocks = new Map<number, string>()
    let turn = makeTurn()

    turn = applyTurnEvent(turn, 1, { type: 'text', block: 0, text: 'Hello ' }, blocks).turn
    turn = applyTurnEvent(turn, 2, { type: 'text', block: 0, text: 'world' }, blocks).turn
    // Duplicate seq 2 must be ignored.
    turn = applyTurnEvent(turn, 2, { type: 'text', block: 0, text: 'world' }, blocks).turn

    expect(turn.last_seq).toBe(2)
    expect(turn.answer_text).toBe('Hello world')

    turn = applyTurnEvent(turn, 3, { type: 'text_removed', block: 0 }, blocks).turn
    expect(turn.answer_text).toBe('')
  })

  it('tracks tool steps, ask_user, title_updated, and finished', () => {
    const blocks = new Map<number, string>()
    let turn = makeTurn()

    turn = applyTurnEvent(
      turn,
      1,
      { type: 'tool_started', call_id: 'c1', tool: 'run_query', sql: 'SELECT 1' },
      blocks,
    ).turn
    expect(turn.steps).toHaveLength(1)
    expect(turn.steps[0]?.ok).toBeNull()
    expect(turn.steps[0]?.sql).toBe('SELECT 1')

    turn = applyTurnEvent(turn, 2, { type: 'tool_finished', call_id: 'c1', ok: true }, blocks).turn
    expect(turn.steps[0]?.ok).toBe(true)

    const titleRes = applyTurnEvent(
      turn,
      3,
      { type: 'title_updated', title: 'Monthly Revenue' },
      blocks,
    )
    expect(titleRes.newTitle).toBe('Monthly Revenue')
    turn = titleRes.turn

    turn = applyTurnEvent(
      turn,
      4,
      { type: 'ask_user', question: 'Which region?', options: ['US', 'EU'] },
      blocks,
    ).turn
    expect(turn.status).toBe('waiting_user')
    expect(turn.ask_prompt?.options).toEqual(['US', 'EU'])

    turn = applyTurnEvent(turn, 5, { type: 'finished', status: 'succeeded' }, blocks).turn
    expect(turn.status).toBe('succeeded')
    expect(turn.ask_prompt).toBeNull()
  })
})
