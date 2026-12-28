import { randomUUID } from 'node:crypto'
import AxeBuilder from '@axe-core/playwright'
import { expect, type Page, test } from '@playwright/test'
import { type RunningServer, startServer } from './server'

const mailApi = `http://127.0.0.1:${process.env.D2D_MAIL_UI_PORT ?? '8025'}/api/v1`

interface MailMessageSummary {
  ID: string
  Subject: string
}

interface MailMessageDetail {
  ID: string
  Subject: string
  Text: string
  HTML: string
}

async function fetchMessages(email: string): Promise<MailMessageSummary[]> {
  const res = await fetch(`${mailApi}/search?query=${encodeURIComponent(`to:${email}`)}`)
  if (!res.ok) return []
  const data = (await res.json()) as { messages?: MailMessageSummary[] }
  return data.messages ?? []
}

async function waitForMailToken(
  email: string,
  expectedKind: 'verify' | 'reset-password',
  minCount = 1,
): Promise<{ token: string; message: MailMessageDetail }> {
  let matched: { token: string; message: MailMessageDetail } | undefined
  await expect
    .poll(
      async () => {
        const summaries = await fetchMessages(email)
        if (summaries.length < minCount) return undefined
        for (const summary of summaries) {
          const detailRes = await fetch(`${mailApi}/message/${summary.ID}`)
          if (!detailRes.ok) continue
          const detail = (await detailRes.json()) as MailMessageDetail
          const match = new RegExp(`/${expectedKind}#token=([0-9a-f]+)`).exec(detail.Text)
          if (match?.[1]) {
            matched = { token: match[1], message: detail }
            return matched
          }
        }
        return undefined
      },
      { timeout: 15_000 },
    )
    .toBeTruthy()
  if (!matched) throw new Error(`No ${expectedKind} token found for ${email}`)
  return matched
}

async function expectAccessible(page: Page, label: string): Promise<void> {
  const { violations } = await new AxeBuilder({ page }).analyze()
  const summary = violations.map((v) => `${v.id}: ${v.nodes.map((n) => n.target).join(' ')}`)
  expect(summary, label).toEqual([])
}

let server: RunningServer | null = null

test.afterEach(async () => {
  if (server) {
    await server.stop()
    server = null
  }
})

test('renders split layout with logo and animated SVG, hides graphic below 900px, and stops animation on reduced motion', async ({
  page,
}) => {
  server = await startServer()
  const errors: string[] = []
  page.on('pageerror', (err) => errors.push(err.message))
  page.on('console', (msg) => {
    // Unauthenticated pages probe /api/v1/auth/me and /ws/app, which return 401 before login.
    if (
      msg.type() === 'error' &&
      !msg.text().includes('/ws/app') &&
      !msg.text().includes('status of 401')
    ) {
      errors.push(msg.text())
    }
  })

  await page.setViewportSize({ width: 1280, height: 900 })
  await page.goto(`${server.url}/login`)
  await expect(page.getByTestId('login-page')).toBeVisible()

  const graphicPanel = page.getByTestId('auth-graphic-panel')
  const formColumn = page.getByTestId('login-page').locator('> div').first()
  await expect(graphicPanel).toBeVisible()

  const formBox = await formColumn.boundingBox()
  const graphicBox = await graphicPanel.boundingBox()
  expect(formBox).toBeTruthy()
  expect(graphicBox).toBeTruthy()
  if (formBox && graphicBox) {
    expect(Math.abs(formBox.width - graphicBox.width)).toBeLessThanOrEqual(2)
  }

  const logoLoaded = await page.getByTestId('auth-logo').evaluate((el) => {
    const img = el as HTMLImageElement
    return img.complete && img.naturalWidth > 0
  })
  expect(logoLoaded).toBe(true)

  const animActive = await page
    .locator('.d2d-auth-flow')
    .first()
    .evaluate((el) => getComputedStyle(el).animationName)
  expect(animActive).not.toBe('none')

  await page.emulateMedia({ reducedMotion: 'reduce' })
  const animReduced = await page
    .locator('.d2d-auth-flow')
    .first()
    .evaluate((el) => getComputedStyle(el).animationName)
  expect(animReduced).toBe('none')

  for (const width of [899, 375]) {
    await page.setViewportSize({ width, height: 900 })
    await expect(graphicPanel).toBeHidden()
    const overflow = await page.evaluate(
      () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
    )
    expect(overflow, `overflow at ${width}px`).toBeLessThanOrEqual(0)
  }

  expect(errors).toEqual([])
})

test('registers email-only, validates fields in en/vi, sets password on /verify, shows logged-in account, and logs out', async ({
  page,
}) => {
  server = await startServer()
  const email = `e2e-${randomUUID()}@example.com`
  const password = 'a very safe horse battery password'

  await page.setViewportSize({ width: 1280, height: 900 })
  await page.goto(`${server.url}/register`)
  await expect(page.getByTestId('register-page')).toBeVisible()

  // Registration asks only for the email address (no password field).
  await expect(page.locator('input[type="password"]')).toHaveCount(0)
  await expect(page.getByTestId('register-email')).toHaveAttribute('autocomplete', 'email')

  // Field error in English, then in Vietnamese.
  await page.getByTestId('register-submit').click()
  await expect(page.getByTestId('register-page')).toContainText('Enter your email address.')

  await page.getByTestId('locale-select').click()
  await page.getByRole('option', { name: 'Vietnamese' }).click()
  await page.getByTestId('register-email').fill('üser@example.com')
  await page.getByTestId('register-submit').click()
  await expect(page.getByTestId('register-page')).toContainText('Hãy nhập địa chỉ email hợp lệ.')

  // Switch back to English and submit valid email.
  await page.getByTestId('locale-select').click()
  await page.getByRole('option', { name: 'Tiếng Anh' }).click()
  await page.getByTestId('register-email').fill(email)
  await page.getByTestId('register-submit').click()

  await expect(page.getByTestId('check-email-page')).toBeVisible()
  await expect(page.getByTestId('check-email-page')).toContainText(email)

  // Resend confirmation email and wait for both emails in Mailpit.
  await page.getByTestId('resend-button').click()
  await expect(page.getByTestId('check-email-resent')).toBeVisible()
  const { token } = await waitForMailToken(email, 'verify', 2)

  await page.goto(`${server.url}/verify#token=${token}`)
  await expect(page.getByTestId('verify-page')).toBeVisible()
  await expect(page.getByTestId('verify-password')).toHaveAttribute('autocomplete', 'new-password')

  // Email is not exposed before submit.
  await expect(page.getByTestId('verify-page')).not.toContainText(email)

  // Client validation beside each field.
  await page.getByTestId('verify-password').fill('short')
  await page.getByTestId('verify-confirm-password').fill('mismatch')
  await page.getByTestId('verify-submit').click()
  await expect(page.getByTestId('verify-page')).toContainText('Use at least 10 characters.')
  await expect(page.getByTestId('verify-page')).toContainText('The two passwords do not match.')

  // Common password rejected by server without consuming the token.
  await page.getByTestId('verify-password').fill('1234567890')
  await page.getByTestId('verify-confirm-password').fill('1234567890')
  await page.getByTestId('verify-submit').click()
  await expect(page.getByTestId('verify-page')).toContainText('This password is too common')

  // Valid password verifies and logs in, showing clearly which account is signed in with logout.
  await page.getByTestId('verify-password').fill(password)
  await page.getByTestId('verify-confirm-password').fill(password)
  await page.getByTestId('verify-submit').click()

  await expect(page.getByTestId('verify-signed-in')).toBeVisible()
  await expect(page.getByTestId('verified-email')).toHaveText(email)
  await expect(page.getByTestId('verify-logout')).toBeVisible()
  await expect(page.getByTestId('topbar-account-email')).toHaveText(email)

  // Continuing to the app keeps showing the signed-in account and connects live socket.
  await page.getByTestId('verify-continue').click()
  await expect(page).toHaveURL(/\/app$/)
  await expect(page.getByTestId('projects-page')).toBeVisible()
  await expect(page.getByTestId('topbar-account-email')).toHaveText(email)
  await expect(page.getByTestId('ws-status')).toHaveAttribute('data-state', 'connected')

  // Logging out clears session and returns to login.
  await page.getByTestId('topbar-logout').click()
  await expect(page.getByTestId('login-page')).toBeVisible()
  await expect(page.getByTestId('topbar-account')).toHaveCount(0)

  // Reusing the confirmation link is refused with a clear translated message.
  await page.goto(`${server.url}/verify#token=${token}`)
  await page.getByTestId('verify-password').fill(password)
  await page.getByTestId('verify-confirm-password').fill(password)
  await page.getByTestId('verify-submit').click()
  await expect(page.getByTestId('auth-error')).toContainText(
    'This link was already used or has expired',
  )

  // Missing token on /verify shows a clear invalid-link state without the password form.
  await page.goto(`${server.url}/verify`)
  await expect(page.getByTestId('verify-missing-token')).toBeVisible()
  await expect(page.getByTestId('verify-password')).toHaveCount(0)
})

test('supports international domain name email registration in Vietnamese', async ({ page }) => {
  server = await startServer()
  const local = `e2e-${randomUUID().slice(0, 8)}`
  const displayEmail = `${local}@bücher.example`
  const punycodeEmail = `${local}@xn--bcher-kva.example`

  await page.goto(`${server.url}/register`)
  await page.getByTestId('locale-select').click()
  await page.getByRole('option', { name: 'Vietnamese' }).click()

  await page.getByTestId('register-email').fill(displayEmail)
  await page.getByTestId('register-submit').click()
  await expect(page.getByTestId('check-email-page')).toBeVisible()

  const { message } = await waitForMailToken(punycodeEmail, 'verify')
  expect(message.Subject).toBe('Xác nhận địa chỉ email của bạn')
})

test('logs in with keyboard only, refuses wrong password, and completes forgot/reset password', async ({
  page,
}) => {
  server = await startServer()
  const email = `e2e-${randomUUID()}@example.com`
  const firstPassword = 'first long password 123'
  const nextPassword = 'second long password 456'

  // Register and verify via UI first.
  await page.goto(`${server.url}/register`)
  await page.getByTestId('register-email').fill(email)
  await page.getByTestId('register-submit').click()
  const { token: verifyToken } = await waitForMailToken(email, 'verify')
  await page.goto(`${server.url}/verify#token=${verifyToken}`)
  await page.getByTestId('verify-password').fill(firstPassword)
  await page.getByTestId('verify-confirm-password').fill(firstPassword)
  await page.getByTestId('verify-submit').click()
  await expect(page.getByTestId('verify-signed-in')).toBeVisible()
  await page.getByTestId('verify-logout').click()
  await expect(page.getByTestId('login-page')).toBeVisible()

  // Wrong password on login.
  await page.getByTestId('login-email').fill(email)
  await page.getByTestId('login-password').fill('wrong password attempt')
  await page.getByTestId('login-submit').click()
  await expect(page.getByTestId('auth-error')).toContainText(
    'The email or password is wrong, or the email is not confirmed yet.',
  )

  // Keyboard-only login with Enter.
  await page.getByTestId('login-email').focus()
  await page.keyboard.press('ControlOrMeta+a')
  await page.keyboard.type(email)
  await page.keyboard.press('Tab')
  await page.keyboard.type(firstPassword)
  await page.keyboard.press('Enter')

  await expect(page).toHaveURL(/\/app$/)
  await expect(page.getByTestId('projects-page')).toBeVisible()
  await expect(page.getByTestId('topbar-account-email')).toHaveText(email)

  // Forgot password -> Mailpit reset link -> Reset password.
  await page.getByTestId('topbar-logout').click()
  await page.getByTestId('forgot-password-link').click()
  await expect(page.getByTestId('forgot-password-page')).toBeVisible()
  await page.getByTestId('forgot-email').fill(email)
  await page.getByTestId('forgot-submit').click()
  await expect(page.getByTestId('check-email-page')).toBeVisible()

  const { token: resetToken } = await waitForMailToken(email, 'reset-password')
  await page.goto(`${server.url}/reset-password#token=${resetToken}`)
  await expect(page.getByTestId('reset-password-page')).toBeVisible()
  await page.getByTestId('reset-password').fill(nextPassword)
  await page.getByTestId('reset-confirm-password').fill(nextPassword)
  await page.getByTestId('reset-submit').click()

  await expect(page.getByTestId('reset-success')).toBeVisible()
  await page.getByTestId('reset-login-link').click()

  // Old password no longer works; new password works.
  await page.getByTestId('login-email').fill(email)
  await page.getByTestId('login-password').fill(firstPassword)
  await page.getByTestId('login-submit').click()
  await expect(page.getByTestId('auth-error')).toContainText('The email or password is wrong')

  await page.getByTestId('login-password').fill(nextPassword)
  await page.getByTestId('login-submit').click()
  await expect(page.getByTestId('projects-page')).toBeVisible()
  await expect(page.getByTestId('topbar-account-email')).toHaveText(email)

  // Reusing reset token is refused.
  await page.goto(`${server.url}/reset-password#token=${resetToken}`)
  await page.getByTestId('reset-password').fill('another long password 789')
  await page.getByTestId('reset-confirm-password').fill('another long password 789')
  await page.getByTestId('reset-submit').click()
  await expect(page.getByTestId('auth-error')).toContainText(
    'This link was already used or has expired',
  )
})

test('hydrates signed-in account when reloading /login directly or opening /login?error=...', async ({
  page,
}) => {
  server = await startServer()
  const email = `e2e-${randomUUID()}@example.com`
  const password = 'a long password for reload test'

  await page.goto(`${server.url}/register`)
  await page.getByTestId('register-email').fill(email)
  await page.getByTestId('register-submit').click()
  const { token } = await waitForMailToken(email, 'verify')
  await page.goto(`${server.url}/verify#token=${token}`)
  await page.getByTestId('verify-password').fill(password)
  await page.getByTestId('verify-confirm-password').fill(password)
  await page.getByTestId('verify-submit').click()
  await expect(page.getByTestId('verify-signed-in')).toBeVisible()

  // Direct load and reload of /login should hydrate the active session.
  await page.goto(`${server.url}/login`)
  await expect(page.getByTestId('login-already-signed-in')).toContainText(email)
  await expect(page.getByTestId('topbar-account-email')).toHaveText(email)

  await page.reload()
  await expect(page.getByTestId('login-already-signed-in')).toContainText(email)
  await expect(page.getByTestId('topbar-account-email')).toHaveText(email)

  // Direct load of /login?error=... while signed in shows both the error and account banner.
  await page.goto(`${server.url}/login?error=oauth_account_exists`)
  await expect(page.getByTestId('auth-error')).toContainText('This email already has an account')
  await expect(page.getByTestId('login-already-signed-in')).toContainText(email)
  await expect(page.getByTestId('topbar-account-email')).toHaveText(email)

  await page.getByTestId('login-current-logout').click()
  await expect(page.getByTestId('login-already-signed-in')).toHaveCount(0)
  await expect(page.getByTestId('topbar-account')).toHaveCount(0)
})

test('redirects to login when the session expires on the server', async ({ page, browser }) => {
  server = await startServer()
  const email = `e2e-${randomUUID()}@example.com`
  const password = 'a long password for session test'

  // Register + verify in first browser page.
  await page.goto(`${server.url}/register`)
  await page.getByTestId('register-email').fill(email)
  await page.getByTestId('register-submit').click()
  const { token } = await waitForMailToken(email, 'verify')
  await page.goto(`${server.url}/verify#token=${token}`)
  await page.getByTestId('verify-password').fill(password)
  await page.getByTestId('verify-confirm-password').fill(password)
  await page.getByTestId('verify-submit').click()
  await page.getByTestId('verify-continue').click()
  await expect(page.getByTestId('projects-page')).toBeVisible()
  await expect(page.getByTestId('topbar-account-email')).toHaveText(email)
  await expect(page.getByTestId('ws-status')).toHaveAttribute('data-state', 'connected')

  // Second browser context logs in and revokes all other sessions on the server.
  const otherContext = await browser.newContext()
  try {
    const otherPage = await otherContext.newPage()
    await otherPage.goto(`${server.url}/login`)
    await otherPage.getByTestId('login-email').fill(email)
    await otherPage.getByTestId('login-password').fill(password)
    await otherPage.getByTestId('login-submit').click()
    await expect(otherPage.getByTestId('projects-page')).toBeVisible()
    await expect(otherPage.getByTestId('topbar-account-email')).toHaveText(email)

    const status = await otherPage.evaluate(async () => {
      const res = await fetch('/api/v1/auth/sessions', { method: 'DELETE' })
      return res.status
    })
    expect(status).toBe(204)
  } finally {
    await otherContext.close()
  }

  // First page detects socket end -> /auth/me 401 -> redirects to /login with friendly message.
  await expect(page.getByTestId('login-page')).toBeVisible({ timeout: 10_000 })
  await expect(page.getByTestId('auth-error')).toContainText(
    'Your session has expired. Please log in again.',
  )
})

test('handles OAuth providers, start redirects, and translated OAuth errors', async ({ page }) => {
  server = await startServer()

  // With default server config (no OAuth env vars), provider buttons stay hidden.
  await page.goto(`${server.url}/login`)
  await expect(page.getByTestId('login-page')).toBeVisible()
  await expect(page.getByTestId('oauth-section')).toHaveCount(0)

  // With configured Google and GitHub providers, buttons appear and start OAuth redirect.
  await page.route('**/api/v1/auth/providers', (route) =>
    route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ providers: ['google', 'github'] }),
    }),
  )
  await page.route('**/api/v1/auth/oauth/google/start', (route) =>
    route.fulfill({
      status: 200,
      contentType: 'application/json',
      body: JSON.stringify({ url: `${server?.url}/login?error=oauth_cancelled` }),
    }),
  )

  await page.reload()
  await expect(page.getByTestId('oauth-google')).toBeVisible()
  await expect(page.getByTestId('oauth-github')).toBeVisible()

  await page.getByTestId('oauth-google').click()
  await expect(page.getByTestId('auth-error')).toContainText('The login was cancelled.')

  // All OAuth error query codes show friendly translated messages and never raw codes.
  for (const [code, enText, viText] of [
    ['oauth_account_exists', 'This email already has an account', 'Email này đã có tài khoản'],
    [
      'oauth_identity_taken',
      'already belongs to another account',
      'đã thuộc về một tài khoản khác',
    ],
    ['oauth_state_invalid', 'took too long or was already used', 'đã quá lâu hoặc đã được dùng'],
    ['oauth_failed', 'login with this service failed', 'Không đăng nhập được bằng dịch vụ này'],
    ['signup_closed', 'New accounts are not open', 'chưa được phép tạo tài khoản mới'],
  ] as const) {
    await page.goto(`${server.url}/login?error=${code}`)
    await expect(page.getByTestId('auth-error')).toContainText(enText)
    await expect(page.getByTestId('auth-error')).not.toContainText(code)

    await page.getByTestId('locale-select').click()
    await page.getByRole('option', { name: 'Vietnamese' }).click()
    await expect(page.getByTestId('auth-error')).toContainText(viText)
    await expect(page.getByTestId('auth-error')).not.toContainText(code)

    await page.getByTestId('locale-select').click()
    await page.getByRole('option', { name: 'Tiếng Anh' }).click()
  }
})

for (const theme of ['light', 'dark'] as const) {
  test(`all auth screens pass axe and design rules in ${theme} theme`, async ({ page }) => {
    server = await startServer()
    await page.setViewportSize({ width: 1280, height: 900 })
    await page.addInitScript(
      ([storedTheme]) => {
        window.localStorage.setItem('d2d.theme', storedTheme as string)
      },
      [theme],
    )

    for (const path of [
      '/login',
      '/register',
      '/check-email?type=register',
      '/verify#token=sample-token',
      '/forgot-password',
      '/reset-password#token=sample-token',
    ]) {
      await page.goto(`${server.url}${path}`)
      await expect(page.locator('html')).toHaveAttribute('data-theme', theme)
      await expect(page.getByRole('heading', { level: 1 })).toBeVisible()
      await expectAccessible(page, `${theme} ${path}`)

      const styles = await page.evaluate(() => {
        const bad: string[] = []
        for (const element of document.querySelectorAll('*')) {
          const style = getComputedStyle(element)
          if (style.boxShadow !== 'none') bad.push(`shadow on ${element.outerHTML.slice(0, 80)}`)
          if (style.borderRadius.split(/[ /]+/).some((value) => Number.parseFloat(value) > 2)) {
            bad.push(`radius ${style.borderRadius} on ${element.outerHTML.slice(0, 80)}`)
          }
        }
        return bad
      })
      expect(styles, `styles on ${path}`).toEqual([])
    }
  })
}

test('Vietnamese auth screens pass axe and have no horizontal overflow on mobile', async ({
  page,
}) => {
  server = await startServer()
  await page.addInitScript(() => {
    window.localStorage.setItem('d2d.locale', 'vi')
  })

  for (const path of ['/login', '/register', '/verify#token=sample-token', '/forgot-password']) {
    await page.setViewportSize({ width: 1280, height: 900 })
    await page.goto(`${server.url}${path}`)
    await expect(page.locator('html')).toHaveAttribute('lang', 'vi')
    await expectAccessible(page, `vi ${path}`)

    for (const width of [768, 375]) {
      await page.setViewportSize({ width, height: 900 })
      const overflow = await page.evaluate(
        () => document.documentElement.scrollWidth - document.documentElement.clientWidth,
      )
      expect(overflow, `vi overflow at ${width}px on ${path}`).toBeLessThanOrEqual(0)
    }
  }
})
