import { type ChildProcess, spawn } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import AxeBuilder from '@axe-core/playwright'
import { expect, type Page, test } from '@playwright/test'
import { type RunningServer, startServer } from './server'
import { signIn } from './session'

// The plain runner, without its image. It pairs with the code from its environment.
const RUNNER = resolve(import.meta.dirname, '../../../target/debug/data2dash-runner')

let server: RunningServer
let folder: string
let runner: ChildProcess | undefined

test.beforeAll(async () => {
  server = await startServer()
  folder = mkdtempSync(join(tmpdir(), 'd2d-runner-'))
})

test.afterAll(async () => {
  runner?.kill('SIGKILL')
  await server?.stop()
  if (folder) rmSync(folder, { recursive: true, force: true })
})

function startRunner(code: string, data: string): ChildProcess {
  return spawn(RUNNER, [], {
    env: {
      PATH: process.env.PATH,
      D2D_SERVER_URL: server.url,
      D2D_DATA_DIR: join(folder, data),
      D2D_PAIRING_CODE: code,
    },
    stdio: 'ignore',
  })
}

const exited = (child: ChildProcess) =>
  new Promise<number | null>((done) => child.once('exit', done))

async function addRunner(page: Page): Promise<string> {
  await page.getByTestId('runner-add').click()
  await page.getByTestId('runner-name-submit').click()
  const code = page.getByTestId('pairing-code')
  await expect(code).toHaveText(/^[0-9A-Z]{4}-[0-9A-Z]{4}-[0-9A-Z]{4}$/)
  return (await code.textContent()) as string
}

test('a runner connects, is renamed and is revoked, without a reload', async ({ page }) => {
  await signIn(page, server.url)
  await page.goto(`${server.url}/settings?tab=runner`)
  const addresses: string[] = []
  page.on('request', (request) => addresses.push(request.url()))

  const code = await addRunner(page)
  // The commands come from the public address of this server.
  await expect(page.getByTestId('install-shell')).toHaveText(
    `curl -fsSL ${server.url}/install.sh | sh`,
  )
  await page.getByRole('tab', { name: 'Windows PowerShell' }).click()
  await expect(page.getByTestId('install-powershell')).toHaveText(
    `irm ${server.url}/install.ps1 | iex`,
  )
  const { violations } = await new AxeBuilder({ page }).analyze()
  expect(violations).toEqual([])
  // A reload would drop this mark.
  await page.evaluate(() => Object.assign(window, { notReloaded: true }))

  // A wrong code is refused. The page stays where it is and says what to do.
  const wrong = startRunner('0000-0000-0000', 'wrong')
  expect(await exited(wrong)).not.toBe(0)
  await expect(page.getByTestId('guide-connection')).toContainText('wrong, used or too old')
  await expect(page.getByTestId('guide-new-code')).toBeVisible()

  const started = Date.now()
  runner = startRunner(code, 'data')
  await expect(page.getByTestId('guide-connected')).toBeVisible({ timeout: 5_000 })
  console.log(`Connected ${Date.now() - started} ms after the runner started`)
  await page.getByTestId('guide-done').click()
  await expect(page.getByTestId('runner-status')).toHaveText('Connected')
  await expect(page.getByTestId('runner-version')).not.toHaveText('')
  expect(addresses.filter((address) => address.includes(code))).toEqual([])

  // A new project takes the runner.
  await page.getByTestId('sidebar-logo').click()
  await page.getByTestId('projects-empty-create-button').click()
  await expect(page.getByTestId('create-project-runner')).toContainText('My computer')
  const name = await page.getByTestId('create-project-name').inputValue()
  await page.getByTestId('create-project-submit').click()
  await expect(page.getByTestId('project-card-runner')).toHaveText('My computer')
  await page.getByTestId('sidebar-account-menu').click()
  await page.getByRole('menuitem', { name: 'Settings' }).click()
  await page.getByRole('tab', { name: 'Runner' }).click()
  await expect(page.getByTestId('runner-projects')).toContainText(name)

  const stopped = exited(runner)
  runner.kill('SIGTERM')
  await stopped
  await expect(page.getByTestId('runner-status')).toHaveText('Offline', { timeout: 5_000 })
  await expect(page.getByTestId('runner-banner')).toContainText('data2dash start')

  await page.getByTestId('runner-rename').click()
  await page.getByTestId('runner-name-input').fill('Office server')
  await page.getByTestId('runner-name-submit').click()
  await expect(page.getByTestId('runner-row')).toContainText('Office server')

  await page.getByTestId('runner-revoke').click()
  await expect(page.getByTestId('revoke-projects')).toContainText(name)
  await page.getByTestId('revoke-runner-submit').click()
  await expect(page.getByTestId('runners-empty')).toBeVisible()
  expect(await page.evaluate(() => 'notReloaded' in window)).toBe(true)
})
