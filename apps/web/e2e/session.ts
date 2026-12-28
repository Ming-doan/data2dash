import { randomUUID } from 'node:crypto'
import { expect, type Page } from '@playwright/test'

const mailApi = `http://127.0.0.1:${process.env.D2D_MAIL_UI_PORT ?? '8025'}/api/v1`

async function confirmationToken(email: string): Promise<string | undefined> {
  const found = await (await fetch(`${mailApi}/search?query=to:${email}`)).json()
  const id = found.messages[0]?.ID
  if (!id) return undefined
  const message = await (await fetch(`${mailApi}/message/${id}`)).json()
  return /#token=([0-9a-f]+)/.exec(message.Text)?.[1]
}

/** Gives the browser of `page` a session of a new account, which `/ws/app` needs. */
export async function signIn(page: Page, serverUrl: string): Promise<void> {
  const email = `e2e-${randomUUID()}@example.com`
  const password = 'a long end-to-end password'
  // A page of the server, so that its requests carry the right origin and keep the cookie.
  await page.goto(`${serverUrl}/api/v1`)
  const post = (path: string, body: object) =>
    page.evaluate(
      async ([path, body]) => {
        const response = await fetch(`/api/v1/auth/${path}`, {
          method: 'POST',
          headers: { 'content-type': 'application/json' },
          body,
        })
        return response.status
      },
      [path, JSON.stringify(body)] as const,
    )

  expect(await post('register', { email, password })).toBe(202)
  let token: string | undefined
  await expect
    .poll(async () => {
      token = await confirmationToken(email)
      return token
    })
    .toBeTruthy()
  expect(await post('verify', { token })).toBe(204)
  expect(await post('login', { email, password })).toBe(200)
}
