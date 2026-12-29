import AxeBuilder from '@axe-core/playwright'
import { expect, type Page, test } from '@playwright/test'
import { type RunningServer, startServer } from './server'
import { signIn } from './session'

const ID = '01950000-0000-7000-8000-0000000000a1'

let server: RunningServer

test.beforeAll(async () => {
  server = await startServer()
})

test.afterAll(async () => {
  await server?.stop()
})

/**
 * A connected runner with a Claude plan. A real sign-in needs a real account, so the answers of
 * the server about the runner are written here.
 */
async function withRunner(page: Page, endsSoon: boolean) {
  await page.route('**/api/v1/runners', (route) =>
    route.fulfill({
      json: [
        {
          id: ID,
          name: 'Laptop',
          status: 'online',
          connected_twice: false,
          created_at: '2026-12-28T20:00:00Z',
          pairing_expires_at: null,
          paired_at: '2026-12-28T20:01:00Z',
          last_seen_at: '2026-12-28T20:02:00Z',
          software: '0.4.0',
          keys: null,
          projects: [],
        },
      ],
    }),
  )
  await page.route(`**/api/v1/runners/${ID}/agent`, (route) =>
    route.fulfill({
      json: {
        agent: 'claude',
        state: 'ready',
        version: '2.1.355',
        minimum_version: '2.1.355',
        login_method: 'claude-plan',
        login_ends_at: '2027-01-05T12:00:00Z',
        ends_soon: endsSoon,
      },
    }),
  )
}

test('a sign-in that ends soon is announced on every page', async ({ page }) => {
  await signIn(page, server.url)
  await withRunner(page, true)

  await page.goto(`${server.url}/app`)
  await expect(page.getByTestId('login-ends-banner')).toContainText('January 5, 2027')
  await expect(page.getByTestId('login-ends-banner')).toContainText('data2dash login')

  await page.goto(`${server.url}/settings?tab=runner`)
  await expect(page.getByTestId('agent-method')).toHaveText('Claude plan')
  await expect(page.getByTestId('login-ends-banner')).toBeVisible()
  const { violations } = await new AxeBuilder({ page }).analyze()
  expect(violations).toEqual([])
})

test('no banner while the sign-in lasts', async ({ page }) => {
  await signIn(page, server.url)
  await withRunner(page, false)

  await page.goto(`${server.url}/settings?tab=runner`)
  await expect(page.getByTestId('agent-ends-at')).toHaveText('January 5, 2027')
  await expect(page.getByTestId('login-ends-banner')).toHaveCount(0)
})
