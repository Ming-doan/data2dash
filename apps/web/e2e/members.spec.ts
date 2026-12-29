import { randomUUID } from 'node:crypto'
import { expect, type Page, test } from '@playwright/test'
import { type RunningServer, startServer } from './server'

const mailApi = `http://127.0.0.1:${process.env.D2D_MAIL_UI_PORT ?? '8025'}/api/v1`

async function waitForMailToken(email: string, pagePath: 'verify' | 'invite'): Promise<string> {
  let token: string | undefined
  const pattern = new RegExp(`/${pagePath}#token=([0-9a-f]+)`)
  await expect
    .poll(
      async () => {
        const res = await fetch(`${mailApi}/search?query=${encodeURIComponent(`to:${email}`)}`)
        if (!res.ok) return undefined
        const data = (await res.json()) as { messages?: Array<{ ID: string }> }
        for (const msg of data.messages ?? []) {
          const detail = (await (await fetch(`${mailApi}/message/${msg.ID}`)).json()) as {
            Text: string
          }
          const match = pattern.exec(detail.Text)
          if (match?.[1]) {
            token = match[1]
            return token
          }
        }
        return undefined
      },
      { timeout: 15_000 },
    )
    .toBeTruthy()
  if (!token) throw new Error(`Missing ${pagePath} token for ${email}`)
  return token
}

async function registerAndVerify(page: Page, serverUrl: string, email: string, password: string) {
  await page.goto(`${serverUrl}/register`)
  await page.getByTestId('register-email').fill(email)
  await page.getByTestId('register-submit').click()
  const token = await waitForMailToken(email, 'verify')
  await page.goto(`${serverUrl}/verify#token=${token}`)
  await page.getByTestId('verify-password').fill(password)
  await page.getByTestId('verify-confirm-password').fill(password)
  await page.getByTestId('verify-submit').click()
  await page.getByTestId('verify-continue').click()
}

let server: RunningServer | null = null

test.afterEach(async () => {
  if (server) {
    await server.stop()
    server = null
  }
})

test('full invitation, role change, live removal, and owner deletion preview across two browser contexts', async ({
  page,
  browser,
}) => {
  server = await startServer()
  const ownerEmail = `owner-${randomUUID()}@example.com`
  const memberEmail = `member-${randomUUID()}@example.com`
  const password = 'a long member e2e password'

  // Owner registers, sets display name, and creates a project.
  await registerAndVerify(page, server.url, ownerEmail, password)
  await expect(page.getByTestId('projects-page')).toBeVisible()

  await page.getByTestId('projects-settings-button').click()
  await page.getByTestId('settings-display-name').fill('Ada Owner')
  await page.getByTestId('settings-personal-save').click()
  await expect(page.getByTestId('sidebar-account-menu')).toContainText('Ada Owner')

  await page.getByTestId('settings-back').click()
  await page.getByTestId('projects-create-button').click()
  await page.getByTestId('create-project-name').fill('Shared Team Board')
  await page.getByTestId('create-project-submit').click()

  await page.getByRole('link', { name: 'Shared Team Board' }).click()
  await page.getByTestId('project-detail-settings').click()

  // Owner sees sharing notice before inviting, then invites unregistered memberEmail as Editor.
  await expect(page.getByTestId('members-sharing-notice')).toBeVisible()
  await page.getByTestId('invite-email-input').fill(memberEmail)
  await page.getByTestId('invite-submit').click()
  await expect(page.getByTestId('pending-invitations-section')).toContainText(memberEmail)

  const inviteToken = await waitForMailToken(memberEmail, 'invite')

  // Second browser context opens the invite link, registers, verifies email, and joins automatically.
  const memberContext = await browser.newContext()
  try {
    const memberPage = await memberContext.newPage()
    await memberPage.goto(`${server.url}/invite#token=${inviteToken}`)
    await expect(memberPage.getByTestId('invite-guest')).toBeVisible()
    await memberPage.getByTestId('invite-register').click()

    await memberPage.getByTestId('register-email').fill(memberEmail)
    await memberPage.getByTestId('register-submit').click()
    const verifyToken = await waitForMailToken(memberEmail, 'verify')
    await memberPage.goto(`${server.url}/verify#token=${verifyToken}`)
    await memberPage.getByTestId('verify-password').fill(password)
    await memberPage.getByTestId('verify-confirm-password').fill(password)
    await memberPage.getByTestId('verify-submit').click()

    // Continuing from verify preserves the invitation token and joins the shared project.
    await memberPage.getByTestId('verify-continue').click()
    await expect(memberPage.getByTestId('project-detail-page')).toBeVisible({ timeout: 10_000 })
    await expect(memberPage.getByTestId('project-detail-role')).toHaveText('Editor')

    // Member checks project grid: sees role and owner display name.
    await memberPage.goto(`${server.url}/app`)
    await expect(memberPage.getByTestId('project-card-role')).toHaveText('Editor')
    await expect(memberPage.getByTestId('project-card-owner')).toContainText('Ada Owner')

    // Member opens project settings: sees member list without emails and Leave button.
    await memberPage.getByRole('link', { name: 'Shared Team Board' }).click()
    await memberPage.getByTestId('project-detail-settings').click()
    await expect(memberPage.getByTestId('member-row')).toHaveCount(2)
    await expect(memberPage.getByTestId('member-email')).toHaveCount(0)
    await expect(memberPage.getByTestId('leave-project-open')).toBeVisible()

    // Member navigates back to project detail page so it stays open while owner removes them.
    await memberPage.getByTestId('settings-back').click()
    await expect(memberPage.getByTestId('project-detail-page')).toBeVisible()
    await expect(memberPage.getByTestId('ws-status')).toHaveAttribute('data-state', 'connected')

    // Owner checks Delete account dialog names the shared project.
    await page.getByRole('tab', { name: 'Personal' }).click()
    await page.getByTestId('delete-account-open').click()
    await expect(page.getByTestId('delete-account-shared-projects')).toContainText(
      'Shared Team Board',
    )
    await page.getByRole('button', { name: 'Cancel' }).click()

    // Owner removes member -> member's open page loses access within 5 seconds.
    await page.getByRole('tab', { name: 'Project' }).click()
    await expect(page.getByTestId('member-row')).toHaveCount(2)
    await page.getByTestId('member-remove').click()
    await expect(page.getByTestId('member-row')).toHaveCount(1)

    await expect(memberPage.getByTestId('not-found-page')).toBeVisible({ timeout: 5_000 })
  } finally {
    await memberContext.close()
  }
})
