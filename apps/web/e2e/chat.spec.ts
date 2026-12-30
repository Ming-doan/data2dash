import { readFileSync } from 'node:fs'
import { createServer, type Server } from 'node:http'
import { extname, join, resolve } from 'node:path'
import { expect, test } from '@playwright/test'

const PROJECT_ID = '01950000-0000-7000-8000-0000000000b1'
const RUNNER_ID = '01950000-0000-7000-8000-0000000000a1'
const CHAT_ID = '01950000-0000-7000-8000-0000000000d1'
const TURN_ID = '01950000-0000-7000-8000-0000000000e1'
const RESULT_ID = '01950000-0000-7000-8000-0000000000f1'

const MIME: Record<string, string> = {
  '.html': 'text/html; charset=utf-8',
  '.js': 'application/javascript; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.json': 'application/json',
}

async function startStaticDist(): Promise<{ url: string; stop: () => Promise<void> }> {
  const distDir = resolve(import.meta.dirname, '../dist')
  const indexHtml = readFileSync(join(distDir, 'index.html'))

  const server: Server = createServer((req, res) => {
    const reqPath = (req.url ?? '/').split('?', 1)[0] ?? '/'
    const rel = reqPath === '/' ? 'index.html' : reqPath.replace(/^\/+/, '')
    const full = resolve(distDir, rel)
    if (full.startsWith(distDir) && rel !== 'index.html') {
      try {
        const body = readFileSync(full)
        res.writeHead(200, { 'content-type': MIME[extname(full)] ?? 'application/octet-stream' })
        res.end(body)
        return
      } catch {
        // Fall through to SPA index.html.
      }
    }
    res.writeHead(200, { 'content-type': 'text/html; charset=utf-8' })
    res.end(indexHtml)
  })

  await new Promise<void>((resolveReady) => server.listen(0, '127.0.0.1', resolveReady))
  const address = server.address()
  if (!address || typeof address === 'string') throw new Error('Expected TCP address')
  return {
    url: `http://127.0.0.1:${address.port}`,
    stop: () => new Promise((r) => server.close(() => r())),
  }
}

test('creates a dashboard chat, streams steps, markdown, and chart/table switch', async ({
  page,
}) => {
  const app = await startStaticDist()
  try {
    let wsSend: ((data: string) => void) | undefined
    const createdChats: unknown[] = []

    await page.routeWebSocket('**/ws/app', (ws) => {
      wsSend = (data) => ws.send(data)
      ws.send(JSON.stringify({ type: 'heartbeat' }))
    })

    await page.route('**/api/v1/**', async (route) => {
      const url = new URL(route.request().url())
      const method = route.request().method()
      const path = url.pathname

      if (path === '/api/v1/auth/me') {
        return route.fulfill({
          json: {
            id: '01950000-0000-7000-8000-000000000001',
            email: 'ada@example.com',
            display_name: 'Ada',
            language: 'en',
            theme: 'system',
          },
        })
      }
      if (path === '/api/v1/projects' && method === 'GET') {
        return route.fulfill({ json: [] })
      }
      if (path === `/api/v1/projects/${PROJECT_ID}` && method === 'GET') {
        return route.fulfill({
          json: {
            id: PROJECT_ID,
            name: 'Sales Analytics',
            gradient_seed: '0123456789abcdef0123456789abcdef',
            runner_id: RUNNER_ID,
            role: 'owner',
            owner_name: 'Ada',
            member_count: 1,
            created_at: '2026-12-30T10:00:00Z',
            updated_at: '2026-12-30T10:00:00Z',
          },
        })
      }
      if (path === '/api/v1/runners') {
        return route.fulfill({
          json: [
            {
              id: RUNNER_ID,
              name: 'Laptop',
              status: 'online',
              connected_twice: false,
              created_at: '2026-12-30T09:00:00Z',
              pairing_expires_at: null,
              paired_at: '2026-12-30T09:01:00Z',
              last_seen_at: '2026-12-30T09:02:00Z',
              software: '0.4.0',
              keys: [],
              projects: [],
            },
          ],
        })
      }
      if (path === `/api/v1/runners/${RUNNER_ID}/agent`) {
        return route.fulfill({
          json: {
            agent: 'claude',
            state: 'ready',
            version: '1.0.0',
            minimum_version: null,
            login_method: 'claude-plan',
            login_ends_at: null,
            ends_soon: false,
          },
        })
      }
      if (path === `/api/v1/projects/${PROJECT_ID}/sources`) {
        return route.fulfill({
          json: [
            {
              id: '01950000-0000-7000-8000-0000000000c1',
              project_id: PROJECT_ID,
              runner_id: RUNNER_ID,
              name: 'Warehouse',
              kind: 'postgres',
              config: {},
              warnings: [],
              discovery_status: 'succeeded',
              discovery_error_code: null,
              last_discovered_at: null,
              created_at: '2026-12-30T10:00:00Z',
              updated_at: '2026-12-30T10:00:00Z',
            },
          ],
        })
      }
      if (path === `/api/v1/projects/${PROJECT_ID}/chats` && method === 'GET') {
        return route.fulfill({ json: createdChats })
      }
      if (path === `/api/v1/projects/${PROJECT_ID}/chats` && method === 'POST') {
        const chat = {
          id: CHAT_ID,
          project_id: PROJECT_ID,
          dashboard_id: CHAT_ID,
          title: 'New dashboard',
          created_by: null,
          created_at: '2026-12-30T10:00:00Z',
          updated_at: '2026-12-30T10:00:00Z',
        }
        createdChats.push(chat)
        return route.fulfill({
          status: 201,
          json: chat,
        })
      }
      if (path === `/api/v1/projects/${PROJECT_ID}/chats/${CHAT_ID}` && method === 'GET') {
        return route.fulfill({
          json: {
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
          },
        })
      }
      if (path === `/api/v1/projects/${PROJECT_ID}/chats/${CHAT_ID}/messages` && method === 'POST') {
        return route.fulfill({
          status: 201,
          json: {
            chat_id: CHAT_ID,
            title: 'Revenue by month',
            turn: {
              id: TURN_ID,
              chat_id: CHAT_ID,
              user_id: null,
              status: 'running',
              prompt: 'Show revenue by month',
              answer_text: '',
              ask_prompt: null,
              error_code: null,
              position: 1,
              last_seq: 0,
              created_at: '2026-12-30T10:00:00Z',
              started_at: '2026-12-30T10:00:00Z',
              finished_at: null,
              steps: [],
              results: [],
            },
          },
        })
      }
      if (
        path === `/api/v1/projects/${PROJECT_ID}/chats/${CHAT_ID}/results/${RESULT_ID}` &&
        method === 'GET'
      ) {
        return route.fulfill({
          json: {
            id: RESULT_ID,
            turn_id: TURN_ID,
            kind: 'chart',
            title: 'Monthly Revenue',
            spec: { kind: 'bar', x: 'month', y: ['revenue'], title: 'Monthly Revenue' },
            columns: [
              { name: 'month', data_type: 'text', canonical_type: 'text', precision: null, scale: null },
              { name: 'revenue', data_type: 'float8', canonical_type: 'float64', precision: null, scale: null },
            ],
            rows: [
              ['Jan', 1200],
              ['Feb', 1800],
            ],
            row_count: 2,
            truncated: false,
            created_at: '2026-12-30T10:00:01Z',
          },
        })
      }
      return route.fulfill({ json: {} })
    })

    const errors: string[] = []
    page.on('pageerror', (err) => errors.push(err.message))

    await page.goto(`${app.url}/projects/${PROJECT_ID}`)
    await expect(page.getByTestId('dashboards-grid')).toBeVisible()
    await page.getByTestId('new-dashboard-card').click()

    await expect(page.getByTestId('chat-pane')).toBeVisible()
    await expect(page.getByTestId('chat-empty-state')).toBeVisible()
    await page.getByTestId('chat-input').fill('Show revenue by month')
    await page.getByTestId('chat-send').click()

    await expect(page.getByTestId('chat-turn')).toBeVisible()

    const emit = (seq: number, event: Record<string, unknown>) => {
      wsSend?.(
        JSON.stringify({
          type: 'chat_turn_event',
          project_id: PROJECT_ID,
          chat_id: CHAT_ID,
          turn_id: TURN_ID,
          seq,
          event,
        }),
      )
    }

    emit(1, { type: 'tool_started', call_id: 'c1', tool: 'run_query', sql: 'SELECT month, revenue FROM rev' })
    emit(2, { type: 'tool_finished', call_id: 'c1', ok: true })
    emit(3, { type: 'text', block: 0, text: 'Here is <script>alert(1)</script> revenue.' })
    emit(4, {
      type: 'artifact',
      kind: 'chart',
      result_id: RESULT_ID,
      run_id: RESULT_ID,
      title: 'Monthly Revenue',
      spec: { kind: 'bar', x: 'month', y: ['revenue'], title: 'Monthly Revenue' },
      columns: [
        { name: 'month', data_type: 'text', canonical_type: 'text', precision: null, scale: null },
        { name: 'revenue', data_type: 'float8', canonical_type: 'float64', precision: null, scale: null },
      ],
      row_count: 2,
      truncated: false,
    })
    emit(5, { type: 'finished', status: 'succeeded' })

    await expect(page.getByTestId('markdown-content')).toContainText('<script>alert(1)</script>')
    await expect(page.getByTestId('chart-renderer')).toBeVisible()

    // SQL starts closed and opens on click.
    await expect(page.getByTestId('step-sql-code')).toHaveCount(0)
    await page.getByTestId('step-sql-toggle').click()
    await expect(page.getByTestId('step-sql-code')).toContainText('SELECT month, revenue FROM rev')

    // Switch chart to table view.
    await page.getByTestId('chart-toggle-table').click()
    await expect(page.getByTestId('chart-table-view')).toBeVisible()
    await expect(page.getByTestId('chart-table-view')).toContainText('1,800')

    expect(errors).toEqual([])
  } finally {
    await app.stop()
  }
})
