import { createEffect, createSignal, onSettled } from 'solid-js'
import { useLiveSocket } from '../../api/wsContext'
import {
  type ChatDetail,
  type ChatResultDto,
  type ChatStepDto,
  type ChatTurnDto,
  type ChatTurnStreamEvent,
  cancelOrDequeueTurn,
  getChat,
  getChatResult,
  listTurnEvents,
  retryTurn,
  sendMessage,
  type TurnEventsPage,
} from './api'

export interface ChatStream {
  detail: () => ChatDetail | null
  loading: () => boolean
  error: () => unknown
  sending: () => boolean
  retryingTurn: () => boolean
  reload: () => Promise<void>
  send: (text: string) => Promise<void>
  cancel: (turnId: string) => Promise<void>
  retry: (turnId: string) => Promise<void>
}

export function applyTurnEvent(
  turn: ChatTurnDto,
  seq: number,
  event: ChatTurnStreamEvent,
  blocks: Map<number, string>,
): { turn: ChatTurnDto; newTitle?: string; fetchResultId?: string } {
  if (seq <= turn.last_seq) {
    return { turn }
  }

  const next: ChatTurnDto = {
    ...turn,
    last_seq: seq,
    steps: [...turn.steps],
    results: [...turn.results],
  }
  let newTitle: string | undefined
  let fetchResultId: string | undefined

  switch (event.type) {
    case 'running':
    case 'started':
      next.status = 'running'
      break
    case 'waiting':
      next.status = 'queued'
      break
    case 'retrying':
      next.status = 'running'
      break
    case 'text':
    case 'text_removed': {
      applyText(blocks, event)
      next.answer_text = rebuildAnswerText(blocks)
      break
    }
    case 'tool_started': {
      const exists = next.steps.some((s) => s.call_id === event.call_id)
      if (!exists) {
        const step: ChatStepDto = {
          id: event.call_id,
          turn_id: turn.id,
          seq,
          call_id: event.call_id,
          tool: event.tool,
          input: event.input ?? {},
          ok: null,
          sql: event.sql ?? null,
          run_id: null,
          created_at: new Date().toISOString(),
        }
        next.steps.push(step)
      }
      break
    }
    case 'tool_finished': {
      next.steps = next.steps.map((s) => (s.call_id === event.call_id ? { ...s, ok: event.ok } : s))
      break
    }
    case 'artifact': {
      const already = next.results.some((r) => r.id === event.result_id)
      if (!already) {
        const placeholder: ChatResultDto = {
          id: event.result_id,
          turn_id: turn.id,
          kind: event.kind,
          title: event.title,
          spec: event.spec,
          columns: event.columns,
          rows: [],
          row_count: event.row_count,
          truncated: event.truncated,
          created_at: new Date().toISOString(),
        }
        next.results.push(placeholder)
        fetchResultId = event.result_id
      }
      break
    }
    case 'ask_user':
      next.status = 'waiting_user'
      next.ask_prompt = {
        question: event.question,
        ...(event.options !== undefined ? { options: event.options } : {}),
      }
      break
    case 'title_updated':
      newTitle = event.title
      break
    case 'finished':
      next.status = event.status
      next.error_code = event.error_code ?? null
      next.finished_at = new Date().toISOString()
      if (event.status !== 'waiting_user') {
        next.ask_prompt = null
      }
      break
  }

  return {
    turn: next,
    ...(newTitle !== undefined ? { newTitle } : {}),
    ...(fetchResultId !== undefined ? { fetchResultId } : {}),
  }
}

function applyText(blocks: Map<number, string>, event: ChatTurnStreamEvent) {
  if (event.type === 'text') {
    blocks.set(event.block, (blocks.get(event.block) ?? '') + event.text)
  } else if (event.type === 'text_removed') {
    blocks.delete(event.block)
  }
}

// Joined like the server does (`TurnAccumulator::answer_text`).
function rebuildAnswerText(blocks: Map<number, string>): string {
  return [...blocks.entries()]
    .sort((a, b) => a[0] - b[0])
    .map(([, text]) => text)
    .filter((text) => text !== '')
    .join('\n\n')
}

export function createChatStream(
  projectId: () => string,
  chatId: () => string,
  onTitleUpdated?: (chatId: string, title: string) => void,
): ChatStream {
  const live = useLiveSocket()
  const [detail, setDetail] = createSignal<ChatDetail | null>(null)
  const [loading, setLoading] = createSignal(true)
  const [error, setError] = createSignal<unknown>(null)
  const [sending, setSending] = createSignal(false)
  const [retryingTurn, setRetryingTurn] = createSignal(false)

  const turnBlocks = new Map<string, Map<number, string>>()
  const catchingUp = new Set<string>()
  const newestSeen = new Map<string, number>()
  let loadController: AbortController | undefined

  const getBlocks = (turnId: string, initialText: string): Map<number, string> => {
    let blocks = turnBlocks.get(turnId)
    if (!blocks) {
      blocks = new Map<number, string>()
      if (initialText) blocks.set(0, initialText)
      turnBlocks.set(turnId, blocks)
    }
    return blocks
  }

  const fetchAndStoreResult = async (
    pId: string,
    cId: string,
    turnId: string,
    resultId: string,
  ) => {
    try {
      const full = await getChatResult(pId, cId, resultId)
      setDetail((prev) => {
        if (!prev || prev.chat.id !== cId) return prev
        return {
          ...prev,
          turns: prev.turns.map((t) =>
            t.id === turnId
              ? { ...t, results: t.results.map((r) => (r.id === resultId ? full : r)) }
              : t,
          ),
        }
      })
    } catch {
      // Keep the metadata placeholder if fetching rows fails transiently.
    }
  }

  const applyEventToState = (
    pId: string,
    cId: string,
    turnId: string,
    seq: number,
    event: ChatTurnStreamEvent,
  ) => {
    let resultToFetch: string | undefined
    let titleUpdate: string | undefined

    setDetail((prev) => {
      if (!prev || prev.chat.id !== cId) return prev
      const idx = prev.turns.findIndex((t) => t.id === turnId)
      if (idx < 0) return prev
      const currentTurn = prev.turns[idx]!
      if (seq <= currentTurn.last_seq) return prev

      const blocks = getBlocks(turnId, currentTurn.answer_text)
      const applied = applyTurnEvent(currentTurn, seq, event, blocks)
      resultToFetch = applied.fetchResultId
      titleUpdate = applied.newTitle

      const nextTurns = [...prev.turns]
      nextTurns[idx] = applied.turn
      return {
        chat: titleUpdate !== undefined ? { ...prev.chat, title: titleUpdate } : prev.chat,
        turns: nextTurns,
      }
    })

    if (titleUpdate !== undefined) {
      onTitleUpdated?.(cId, titleUpdate)
    }
    if (resultToFetch !== undefined) {
      void fetchAndStoreResult(pId, cId, turnId, resultToFetch)
    }
  }

  // The stored answer does not say where its blocks start, so an open turn is replayed from the
  // first event: the blocks are rebuilt, and events the turn has not seen yet are applied.
  const catchUpTurn = async (pId: string, cId: string, turnId: string) => {
    if (catchingUp.has(turnId)) return
    catchingUp.add(turnId)
    try {
      const events: TurnEventsPage['events'] = []
      let cursor = 0
      while (true) {
        const page = await listTurnEvents(pId, cId, turnId, cursor)
        events.push(...page.events)
        cursor = events.at(-1)?.seq ?? cursor
        const more = page.events.length > 0
        if (more && cursor < page.last_seq) continue
        // Live events can move the turn past what was fetched while a request is open. Blocks
        // built without them would lose their text, so those events are fetched too.
        let behind = false
        setDetail((prev) => {
          const turn = prev?.turns.find((t) => t.id === turnId)
          if (!turn || events.length === 0) return prev
          behind = more && Math.max(turn.last_seq, newestSeen.get(turnId) ?? 0) > cursor
          if (!behind) {
            const blocks = new Map<number, string>()
            for (const item of events) {
              if (item.seq <= turn.last_seq) applyText(blocks, item.event)
            }
            turnBlocks.set(turnId, blocks)
          }
          return prev
        })
        if (!behind) break
      }
      for (const item of events) {
        applyEventToState(pId, cId, turnId, item.seq, item.event)
      }
    } catch {
      // Ignore catch-up failure; next reload or event will recover.
    } finally {
      catchingUp.delete(turnId)
    }
  }

  // A quiet load keeps the chat on screen and shows no error: it only catches up.
  const load = async (quiet = false) => {
    const pId = projectId()
    const cId = chatId()
    loadController?.abort()
    loadController = new AbortController()
    if (!quiet) {
      setLoading(true)
      setError(null)
    }
    try {
      const data = await getChat(pId, cId, loadController.signal)
      turnBlocks.clear()
      setDetail(data)
      if (quiet) onTitleUpdated?.(cId, data.chat.title)
      for (const turn of data.turns) {
        getBlocks(turn.id, turn.answer_text)
        if (turn.status === 'running' || turn.status === 'waiting_user') {
          void catchUpTurn(pId, cId, turn.id)
        }
      }
    } catch (err) {
      if (!quiet && (err as Error).name !== 'AbortError') {
        setError(err)
      }
    } finally {
      setLoading(false)
    }
  }

  // Events sent while the socket was down never arrive, so read the chat again.
  createEffect(
    () => live.state(),
    (state) => {
      if (state === 'connected' && !loading() && detail()?.chat.id === chatId()) {
        void load(true)
      }
    },
  )

  createEffect(
    () => [projectId(), chatId()] as const,
    () => {
      void load()
    },
  )

  onSettled(() => {
    const unsubscribe = live.subscribe((msg) => {
      if (msg.type !== 'chat_turn_event') return
      if (msg.project_id !== projectId() || msg.chat_id !== chatId()) return
      const current = detail()
      const turn = current?.turns.find((t) => t.id === msg.turn_id)
      newestSeen.set(msg.turn_id, msg.seq)
      if (!turn) {
        void load()
        return
      }
      if (msg.seq > turn.last_seq + 1) {
        void catchUpTurn(msg.project_id, msg.chat_id, msg.turn_id)
        return
      }
      applyEventToState(msg.project_id, msg.chat_id, msg.turn_id, msg.seq, msg.event)
    })
    return () => {
      unsubscribe()
      loadController?.abort()
    }
  })

  const send = async (text: string) => {
    const trimmed = text.trim()
    if (!trimmed) return
    const pId = projectId()
    const cId = chatId()
    setSending(true)
    try {
      const res = await sendMessage(pId, cId, trimmed)
      setDetail((prev) => {
        if (!prev || prev.chat.id !== cId) return prev
        const exists = prev.turns.some((t) => t.id === res.turn.id)
        const turns = exists
          ? prev.turns.map((t) => (t.id === res.turn.id ? res.turn : t))
          : [...prev.turns, res.turn]
        return {
          chat: res.title ? { ...prev.chat, title: res.title } : prev.chat,
          turns,
        }
      })
      if (res.title) {
        onTitleUpdated?.(cId, res.title)
      }
    } finally {
      setSending(false)
    }
  }

  const cancel = async (turnId: string) => {
    const pId = projectId()
    const cId = chatId()
    await cancelOrDequeueTurn(pId, cId, turnId)
    setDetail((prev) => {
      if (!prev || prev.chat.id !== cId) return prev
      const target = prev.turns.find((t) => t.id === turnId)
      if (!target) return prev
      if (target.status === 'queued') {
        return { ...prev, turns: prev.turns.filter((t) => t.id !== turnId) }
      }
      return {
        ...prev,
        turns: prev.turns.map((t) =>
          t.id === turnId ? { ...t, status: 'cancelled', ask_prompt: null } : t,
        ),
      }
    })
  }

  const retry = async (turnId: string) => {
    const pId = projectId()
    const cId = chatId()
    setRetryingTurn(true)
    try {
      const updated = await retryTurn(pId, cId, turnId)
      turnBlocks.delete(turnId)
      getBlocks(turnId, updated.answer_text)
      setDetail((prev) => {
        if (!prev || prev.chat.id !== cId) return prev
        return {
          ...prev,
          turns: prev.turns.map((t) => (t.id === turnId ? updated : t)),
        }
      })
    } finally {
      setRetryingTurn(false)
    }
  }

  return {
    detail,
    loading,
    error,
    sending,
    retryingTurn,
    reload: () => load(),
    send,
    cancel,
    retry,
  }
}
