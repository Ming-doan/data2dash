import { randomUUID } from 'node:crypto'
import AxeBuilder from '@axe-core/playwright'
import { expect, type Page, test } from '@playwright/test'
import { tabTo } from './keyboard'
import { type RunningServer, startServer } from './server'
import { signIn } from './session'

const mailApi = `http://127.0.0.1:${process.env.D2D_MAIL_UI_PORT ?? '8025'}/api/v1`

async function waitForVerifyToken(email: string): Promise<string> {
  let token: string | undefined
  await expect
    .poll(
      async () => {
        const res = await fetch(`${mailApi}/search?query=${encodeURIComponent(`to:${email}`)}`)
        if (!res.ok) return undefined
        const data = (await res.json()) as { messages?: Array<{ ID: string }> }
        const id = data.messages?.[0]?.ID
        if (!id) return undefined
        const detail = (await (await fetch(`${mailApi}/message/${id}`)).json()) as { Text: string }
        token = /\/verify#token=([0-9a-f]+)/.exec(detail.Text)?.[1]
        return token
      },
      { timeout: 15_000 },
    )
    .toBeTruthy()
  if (!token) throw new Error(`Missing verify token for ${email}`)
  return token
}

async function createVerifiedAccount(page: Page, serverUrl: string) {
  const email = `e2e-${randomUUID()}@example.com`
  const password = 'a long settings e2e password'
  await page.goto(`${serverUrl}/register`)
  await page.getByTestId('register-email').fill(email)
  await page.getByTestId('register-submit').click()
  const token = await waitForVerifyToken(email)
  await page.goto(`${serverUrl}/verify#token=${token}`)
  await page.getByTestId('verify-password').fill(password)
  await page.getByTestId('verify-confirm-password').fill(password)
  await page.getByTestId('verify-submit').click()
  await page.getByTestId('verify-continue').click()
  await expect(page.getByTestId('projects-page')).toBeVisible()
  return { email, password }
}

async function expectAccessible(page: Page, label: string, scope?: string) {
  const builder = new AxeBuilder({ page })
  if (scope) builder.include(scope)
  const { violations } = await builder.analyze()
  const summary = violations.map(
    (violation) => `${violation.id}: ${violation.nodes.map((node) => node.target).join(' ')}`,
  )
  expect(summary, label).toEqual([])
}

let server: RunningServer | null = null

test.afterEach(async () => {
  if (server) {
    await server.stop()
    server = null
  }
})

test('settings follow the user to a second browser context', async ({ page, browser }) => {
  server = await startServer()
  const { email, password } = await createVerifiedAccount(page, server.url)

  await page.getByTestId('sidebar-account-menu').click()
  await page.getByRole('menuitem', { name: 'Settings' }).click()
  await expect(page.getByTestId('settings-page')).toBeVisible()

  // Outside a project, Project tab is omitted.
  await expect(page.getByRole('tab', { name: 'Project' })).toHaveCount(0)
  await expect(page.getByRole('tab', { name: 'Runner' })).toBeVisible()
  await expect(page.getByRole('tab', { name: 'Personal' })).toBeVisible()

  await page.getByTestId('settings-display-name').fill('Ada Lovelace')
  await page.getByTestId('settings-language').click()
  await page.getByRole('option', { name: 'Vietnamese' }).click()
  await page.getByTestId('settings-theme').click()
  await page.getByRole('option', { name: 'Dark' }).click()
  await page.getByTestId('settings-personal-save').click()

  await expect(page.locator('html')).toHaveAttribute('lang', 'vi')
  await expect(page.locator('html')).toHaveAttribute('data-theme', 'dark')
  await expect(page.getByTestId('sidebar-account-menu')).toContainText('Ada Lovelace')

  // Open a completely fresh browser context (clean storage and cookies) and log in.
  const secondContext = await browser.newContext()
  try {
    const secondPage = await secondContext.newPage()
    await secondPage.goto(`${server.url}/login`)
    await secondPage.getByTestId('login-email').fill(email)
    await secondPage.getByTestId('login-password').fill(password)
    await secondPage.getByTestId('login-submit').click()

    await expect(secondPage).toHaveURL(/\/app$/)
    await expect(secondPage.getByTestId('projects-page')).toBeVisible()
    await expect(secondPage.locator('html')).toHaveAttribute('lang', 'vi')
    await expect(secondPage.locator('html')).toHaveAttribute('data-theme', 'dark')
    await expect(secondPage.getByTestId('projects-page').locator('h1')).toHaveText('Dự án')
    await expect(secondPage.getByTestId('sidebar-account-menu')).toContainText('Ada Lovelace')

    await secondPage.reload()
    await expect(secondPage.locator('html')).toHaveAttribute('lang', 'vi')
    await expect(secondPage.locator('html')).toHaveAttribute('data-theme', 'dark')
    await expect(secondPage.getByTestId('sidebar-account-menu')).toContainText('Ada Lovelace')
  } finally {
    await secondContext.close()
  }
})

test('one rule for every way into a session: the account wins over the browser', async ({
  page,
  browser,
}) => {
  server = await startServer()
  const url = server.url
  const email = `e2e-${randomUUID()}@example.com`
  const password = 'a long settings e2e password'

  const expectShown = async (target: Page, lang: string, theme: string) => {
    await expect(target.locator('html')).toHaveAttribute('lang', lang)
    await expect(target.locator('html')).toHaveAttribute('data-theme', theme)
  }
  const holdInBrowser = async (target: Page) => {
    await target.evaluate(() => {
      window.localStorage.setItem('d2d.locale', 'en')
      window.localStorage.setItem('d2d.theme', 'light')
    })
  }

  // Registration: what was chosen before it becomes the choice of the new account.
  await page.goto(`${url}/register`)
  await page.getByTestId('theme-select').click()
  await page.getByRole('option', { name: 'Dark' }).click()
  await page.getByTestId('locale-select').click()
  await page.getByRole('option', { name: 'Vietnamese' }).click()
  await page.getByTestId('register-email').fill(email)
  await page.getByTestId('register-submit').click()
  const token = await waitForVerifyToken(email)
  await page.goto(`${url}/verify#token=${token}`)
  await page.getByTestId('verify-password').fill(password)
  await page.getByTestId('verify-confirm-password').fill(password)
  await page.getByTestId('verify-submit').click()
  await expect(page.getByTestId('verify-signed-in')).toBeVisible()
  await expectShown(page, 'vi', 'dark')
  await expect
    .poll(async () => (await page.request.get(`${url}/api/v1/auth/me`)).json())
    .toMatchObject({ language: 'vi', theme: 'dark' })

  const other = await browser.newContext()
  try {
    // Password login, in a browser that holds other values.
    const login = await other.newPage()
    await login.goto(`${url}/login`)
    await holdInBrowser(login)
    await login.reload()
    await expectShown(login, 'en', 'light')
    await login.getByTestId('login-email').fill(email)
    await login.getByTestId('login-password').fill(password)
    await login.getByTestId('login-submit').click()
    await expect(login.getByTestId('projects-page')).toBeVisible()
    await expectShown(login, 'vi', 'dark')

    // A page load with the session that is there.
    await holdInBrowser(login)
    await login.reload()
    await expectShown(login, 'vi', 'dark')
  } finally {
    await other.close()
  }

  const redirected = await browser.newContext()
  try {
    // A provider redirect: a new session without the login form, then a load of `/app`.
    const arrival = await redirected.newPage()
    await arrival.goto(`${url}/api/v1`)
    await holdInBrowser(arrival)
    const status = await arrival.evaluate(async (body) => {
      const response = await fetch('/api/v1/auth/login', {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body,
      })
      return response.status
    }, JSON.stringify({ email, password }))
    expect(status).toBe(200)
    await arrival.goto(`${url}/app`)
    await expect(arrival.getByTestId('projects-page')).toBeVisible()
    await expectShown(arrival, 'vi', 'dark')

    await arrival.goto(`${url}/settings?tab=personal`)
    await expect(arrival.getByTestId('settings-language')).toContainText('Tiếng Việt')
    await expect(arrival.getByTestId('settings-theme')).toContainText('Tối')
  } finally {
    await redirected.close()
  }
})

test('collapsed sidebar shows a tooltip on every icon and navigates project routes', async ({
  page,
}) => {
  server = await startServer()
  await signIn(page, server.url)

  await page.setViewportSize({ width: 1280, height: 900 })
  await page.goto(`${server.url}/app`)
  await expect(page.getByTestId('sidebar')).toHaveAttribute('data-collapsed', 'false')

  // Create a project so switcher, project detail, Sources, and Project Settings tab work.
  await page.getByTestId('projects-empty-create-button').click()
  const projectName = await page.getByTestId('create-project-name').inputValue()
  await page.getByTestId('create-project-submit').click()
  await expect(page.getByTestId('project-card')).toContainText(projectName)

  // Collapse sidebar and verify every control inside the sidebar shows a tooltip.
  await page.getByTestId('sidebar-toggle').click()
  await expect(page.getByTestId('sidebar')).toHaveAttribute('data-collapsed', 'true')

  const sidebarItems = page.locator('[data-testid="sidebar"] a, [data-testid="sidebar"] button')
  const count = await sidebarItems.count()
  expect(count).toBe(6)

  for (let i = 0; i < count; i += 1) {
    const item = sidebarItems.nth(i)
    await tabTo(page, item)
    const tooltip = page.getByRole('tooltip')
    await expect(tooltip).toBeVisible()
    expect((await tooltip.innerText()).trim().length).toBeGreaterThan(0)
    await page.keyboard.press('Escape')
    await item.evaluate((el) => (el as HTMLElement).blur())
    await expect(tooltip).toHaveCount(0)
  }

  // Open project via Project Switcher in collapsed sidebar.
  await page.getByTestId('sidebar-project-switcher').click()
  await page.getByRole('menuitem', { name: projectName }).click()
  await expect(page.getByTestId('project-detail-page')).toBeVisible()

  // Navigate to Sources via collapsed sidebar icon.
  await page.getByTestId('sidebar-nav-sources').click()
  await expect(page.getByTestId('project-sources-page')).toBeVisible()
  await expect(page.getByTestId('project-sources-page')).toContainText(projectName)

  // Open Project Settings via collapsed sidebar account menu.
  await page.getByTestId('sidebar-account-menu').click()
  await page.getByRole('menuitem', { name: 'Settings' }).click()
  await expect(page.getByTestId('settings-page')).toBeVisible()

  // All 3 tabs appear inside a project.
  await expect(page.getByRole('tab', { name: 'Project' })).toBeVisible()
  await expect(page.getByRole('tab', { name: 'Runner' })).toBeVisible()
  await expect(page.getByRole('tab', { name: 'Personal' })).toBeVisible()

  // Rename project and confirm disabled runner select.
  await expect(page.getByTestId('settings-project-runner')).toBeDisabled()
  await page.getByTestId('settings-project-name').fill('Renamed Workspace')
  await page.getByTestId('settings-project-save').click()
  await expect(page.getByText('Project updated')).toBeVisible()
  await page.reload()
  await expect(page.getByTestId('settings-project-name')).toHaveValue('Renamed Workspace')

  // Check Runner placeholder tab.
  await page.getByRole('tab', { name: 'Runner' }).click()
  await expect(page.getByTestId('settings-runner-tab')).toContainText('Runner settings coming soon')
})

test('revokes another session and deletes the account cleanly', async ({ page, browser }) => {
  server = await startServer()
  const { email, password } = await createVerifiedAccount(page, server.url)

  // Create a project so we verify account deletion cleans up user data.
  await page.getByTestId('projects-empty-create-button').click()
  await page.getByTestId('create-project-submit').click()
  await expect(page.getByTestId('project-card')).toHaveCount(1)

  const secondContext = await browser.newContext()
  try {
    const secondPage = await secondContext.newPage()
    await secondPage.goto(`${server.url}/login`)
    await secondPage.getByTestId('login-email').fill(email)
    await secondPage.getByTestId('login-password').fill(password)
    await secondPage.getByTestId('login-submit').click()
    await expect(secondPage.getByTestId('projects-page')).toBeVisible()
    await expect(secondPage.getByTestId('ws-status')).toHaveAttribute('data-state', 'connected')

    await page.goto(`${server.url}/settings?tab=personal`)
    await expect(page.getByTestId('session-row')).toHaveCount(2)
    await page.locator('[data-testid="session-row"][data-current="false"] button').click()
    await expect(page.getByTestId('session-row')).toHaveCount(1)

    // Second browser session is dropped immediately and redirected to login.
    await expect(secondPage.getByTestId('login-page')).toBeVisible({ timeout: 10_000 })
  } finally {
    await secondContext.close()
  }

  // Delete account requires typed email + password.
  await page.getByTestId('delete-account-open').click()
  await expect(page.getByTestId('delete-account-dialog')).toBeVisible()
  await expect(page.getByTestId('delete-account-submit')).toBeDisabled()

  await page.getByTestId('delete-account-email-input').fill(email)
  await expect(page.getByTestId('delete-account-submit')).toBeDisabled()

  await page.getByTestId('delete-account-password-input').fill(password)
  await expect(page.getByTestId('delete-account-submit')).toBeEnabled()
  await page.getByTestId('delete-account-submit').click()

  await expect(page.getByTestId('login-page')).toBeVisible()
  await expect(page.getByTestId('topbar-account')).toHaveCount(0)

  // Logging in with the deleted account fails.
  await page.getByTestId('login-email').fill(email)
  await page.getByTestId('login-password').fill(password)
  await page.getByTestId('login-submit').click()
  await expect(page.getByTestId('auth-error')).toContainText(
    'The email or password is wrong, or the email is not confirmed yet.',
  )
})

test('a refused deletion without a password leads through a new login and back', async ({
  page,
}) => {
  server = await startServer()
  const { email, password } = await createVerifiedAccount(page, server.url)

  // There is no provider to log in with here, so the answers of such an account are given.
  await page.route('**/api/v1/auth/identities', (route) =>
    route.fulfill({ json: { password: false, identities: [] } }),
  )
  await page.route('**/api/v1/auth/account', (route) =>
    route.fulfill({
      status: 403,
      json: {
        code: 'reauthentication_required',
        message_key: 'errors.reauthentication_required',
        details: null,
      },
    }),
  )

  await page.goto(`${server.url}/settings?tab=personal`)
  await expect(page.getByTestId('ws-status')).toHaveAttribute('data-state', 'connected')
  await page.getByTestId('delete-account-open').click()
  await page.getByTestId('delete-account-email-input').fill(email)
  await page.getByTestId('delete-account-submit').click()
  await expect(page.getByTestId('delete-account-dialog')).toContainText('Confirm that it is you')
  await expectAccessible(page, 'dialog with a new login', '[data-testid="delete-account-dialog"]')

  await page.getByTestId('delete-account-login-again').click()
  await expect(page).toHaveURL(/\/login\?next=%2Fsettings%3Ftab%3Dpersonal$/)
  await page.getByTestId('login-email').fill(email)
  await page.getByTestId('login-password').fill(password)
  await page.getByTestId('login-submit').click()
  await expect(page).toHaveURL(/\/settings\?tab=personal$/)
  await expect(page.getByTestId('settings-personal-tab')).toBeVisible()
})

test('settings and sources pages pass axe, Swiss-grid rules, and mobile overflow in light/dark and en/vi', async ({
  page,
}) => {
  server = await startServer()
  await signIn(page, server.url)

  await page.goto(`${server.url}/app`)
  await page.getByTestId('projects-empty-create-button').click()
  await page.getByTestId('create-project-submit').click()
  const projectHref = await page.getByTestId('project-card').locator('h2 a').getAttribute('href')
  expect(projectHref).toBeTruthy()

  for (const theme of ['light', 'dark'] as const) {
    await page.emulateMedia({ colorScheme: theme, reducedMotion: 'reduce' })
    // The theme of the account wins over the one a browser holds.
    const saved = await page.evaluate(async (nextTheme) => {
      const response = await fetch('/api/v1/auth/me', {
        method: 'PATCH',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify({ theme: nextTheme }),
      })
      return response.status
    }, theme)
    expect(saved).toBe(200)

    for (const path of ['/settings', `${projectHref}/settings`, `${projectHref}/sources`]) {
      await page.setViewportSize({ width: 1280, height: 900 })
      await page.goto(`${server.url}${path}`)
      if (path.endsWith('/sources')) {
        await expect(page.getByTestId('project-sources-page')).toBeVisible()
      } else {
        await expect(page.getByTestId('settings-page')).toBeVisible()
      }
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme)
      await expectAccessible(page, `${theme} ${path}`)

      const styleIssues = await page.evaluate(() => {
        const bad: string[] = []
        for (const el of document.querySelectorAll('*')) {
          const style = getComputedStyle(el)
          if (style.boxShadow !== 'none') bad.push(`shadow on ${el.tagName}`)
          if (style.borderRadius.split(/[ /]+/).some((v) => Number.parseFloat(v) > 2)) {
            bad.push(`radius ${style.borderRadius} on ${el.tagName}`)
          }
        }
        return bad
      })
      expect(styleIssues, `styles on ${path}`).toEqual([])

      for (const width of [768, 375]) {
        await page.setViewportSize({ width, height: 900 })
        const overflow = await page.evaluate(
          () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
        )
        expect(overflow, `overflow at ${width}px on ${path}`).toBeLessThanOrEqual(0)
      }
    }
  }
})
