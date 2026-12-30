import { flush } from 'solid-js'
import { afterEach, describe, expect, it, vi } from 'vitest'
import { chatDetail, json, makeTurn, mockFetch, renderPane, settle } from './testSupport'

describe('ChatPane streaming', () => {
  afterEach(() => {
    document.body.innerHTML = ''
    vi.restoreAllMocks()
  })

  it('separates text blocks with an empty line, also after a reload', async () => {
    const events = [
      { seq: 1, event: { type: 'text', block: 0, text: 'I look at it.' } },
      { seq: 2, event: { type: 'text', block: 1, text: '## Result' } },
    ]
    mockFetch((request) =>
      request.url.includes('/events')
        ? json({ status: 'running', last_seq: 2, events: request.url.endsWith('=0') ? events : [] })
        : json(chatDetail([makeTurn({ last_seq: 2, answer_text: 'I look at it.\n\n## Result' })])),
    )
    const pane = renderPane()
    await settle()

    pane.emit(3, { type: 'text', block: 2, text: 'Done.' })
    expect(document.querySelector('h2')?.textContent).toBe('Result')
    expect(document.body.textContent).not.toContain('it.## Result')

    pane.emit(4, { type: 'text_removed', block: 1 })
    expect(document.querySelector('h2')).toBeNull()
    expect(document.body.textContent).toContain('I look at it.')
    expect(document.body.textContent).toContain('Done.')
    pane.dispose()
  })

  it('finishes a turn whose last events were sent while the socket was down', async () => {
    let finished = false
    mockFetch((request) => {
      if (request.url.includes('/events')) {
        return json({ status: 'running', last_seq: 0, events: [] })
      }
      return json(chatDetail([makeTurn({ status: finished ? 'succeeded' : 'running' })]))
    })
    const pane = renderPane()
    await settle()

    finished = true
    pane.drop()
    await settle()

    expect(document.querySelector('[data-testid="chat-turn"]')?.getAttribute('data-turn-status')).toBe(
      'succeeded',
    )
    pane.dispose()
  })

  it('keeps the message and its open SQL while events arrive', async () => {
    const step = {
      id: 's1',
      turn_id: 'turn-1',
      seq: 1,
      call_id: 'c1',
      tool: 'run_query',
      input: {},
      ok: null,
      sql: 'SELECT 1',
      run_id: null,
      created_at: '2026-12-30T10:00:01Z',
    }
    mockFetch((request) =>
      request.url.includes('/events')
        ? json({ status: 'running', last_seq: 1, events: [] })
        : json(chatDetail([makeTurn({ last_seq: 1, steps: [step] })])),
    )
    const pane = renderPane()
    await settle()
    document.querySelector<HTMLButtonElement>('[data-testid="step-sql-toggle"]')!.click()
    flush()
    const article = document.querySelector('article')

    pane.emit(2, { type: 'tool_finished', call_id: 'c1', ok: true })
    pane.emit(3, { type: 'text', block: 0, text: 'Done.' })

    expect(document.querySelector('article')).toBe(article)
    expect(article?.textContent).toContain('Done.')
    expect(document.querySelector('[data-testid="step-sql-code"]')).not.toBeNull()
    pane.dispose()
  })

  it('keeps text that arrives while the turn is replayed', async () => {
    const text = (seq: number, value: string) => ({
      seq,
      event: { type: 'text' as const, block: 0, text: value },
    })
    const page = (events: ReturnType<typeof text>[]) =>
      json({ status: 'running', last_seq: events.at(-1)!.seq, events })
    let answer = () => {}
    mockFetch((request) => {
      if (!request.url.includes('/events')) {
        return json(chatDetail([makeTurn({ last_seq: 3, answer_text: 'one two three' })]))
      }
      if (!request.url.endsWith('=0')) return page([text(4, ' FOUR')])
      return new Promise((resolve) => {
        answer = () => resolve(page([text(1, 'one'), text(2, ' two'), text(3, ' three')]))
      })
    })
    const pane = renderPane()
    await settle()

    pane.emit(4, text(4, ' FOUR').event)
    answer()
    await settle()
    pane.emit(5, text(5, ' five').event)

    expect(document.querySelector('article')?.textContent).toContain('one two three FOUR five')
    pane.dispose()
  })
})
