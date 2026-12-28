import AxeBuilder from '@axe-core/playwright'
import { expect, type Page, test } from '@playwright/test'
import { type RunningServer, startServer } from './server'
import { signIn } from './session'

let server: RunningServer | null = null

test.afterEach(async () => {
  if (server) {
    await server.stop()
    server = null
  }
})

async function expectAccessible(page: Page, label: string, scope?: string) {
  const builder = new AxeBuilder({ page })
  if (scope) builder.include(scope)
  const { violations } = await builder.analyze()
  const summary = violations.map(
    (violation) => `${violation.id}: ${violation.nodes.map((node) => node.target).join(' ')}`,
  )
  expect(summary, label).toEqual([])
}

test('empty state, one-click-plus-confirm create, persistence across reload, detail route, /app route, and typed delete', async ({
  page,
}) => {
  server = await startServer()
  await signIn(page, server.url)

  const errors: string[] = []
  page.on('pageerror', (err) => errors.push(err.message))
  page.on('console', (msg) => {
    if (msg.type() === 'error') errors.push(msg.text())
  })

  await page.goto(server.url)
  await expect(page.getByTestId('projects-page')).toBeVisible()
  await expect(page.getByTestId('projects-empty')).toBeVisible()
  await expect(page.getByTestId('projects-settings-button')).toBeVisible()
  await expect(page.getByTestId('projects-create-button')).toBeVisible()

  // Settings button opens /settings stub and back returns to projects.
  await page.getByTestId('projects-settings-button').click()
  await expect(page.getByTestId('settings-stub-page')).toBeVisible()
  await page.getByTestId('topbar-back').click()
  await expect(page.getByTestId('projects-empty')).toBeVisible()

  // One click on create + confirm creates a project with random Adjective Noun name.
  await page.getByTestId('projects-empty-create-button').click()
  const createDialog = page.getByTestId('create-project-dialog')
  await expect(createDialog).toBeVisible()

  const nameInput = page.getByTestId('create-project-name')
  await expect(nameInput).toHaveValue(/^[A-Z][a-z]+ [A-Z][a-z]+$/)
  await expect(page.getByTestId('create-project-runner')).toBeDisabled()

  await page.getByTestId('create-project-reroll').click()
  await expect(nameInput).toHaveValue(/^[A-Z][a-z]+ [A-Z][a-z]+$/)
  const projectName = await nameInput.inputValue()

  await page.getByTestId('create-project-submit').click()
  await expect(createDialog).toHaveCount(0)

  const grid = page.getByTestId('projects-grid')
  await expect(grid).toBeVisible()
  const card = page.getByTestId('project-card')
  await expect(card).toHaveCount(1)
  await expect(card).toContainText(projectName)

  const gradient = card.getByTestId('project-card-gradient')
  const seed = await gradient.getAttribute('data-gradient-seed')
  expect(seed).toMatch(/^[0-9a-f]{32}$/)
  const bgImage = await gradient.evaluate((el) => getComputedStyle(el).backgroundImage)
  expect(bgImage).toContain('linear-gradient(')

  // Reloading / preserves the exact name and gradient.
  await page.reload()
  await expect(page.getByTestId('project-card')).toContainText(projectName)
  await expect(page.getByTestId('project-card-gradient')).toHaveAttribute(
    'data-gradient-seed',
    seed ?? '',
  )
  expect(
    await page
      .getByTestId('project-card-gradient')
      .evaluate((el) => getComputedStyle(el).backgroundImage),
  ).toBe(bgImage)

  // /app also mounts the project grid.
  await page.goto(`${server.url}/app`)
  await expect(page.getByTestId('projects-grid')).toBeVisible()
  await expect(page.getByTestId('project-card')).toContainText(projectName)

  // Opening the project navigates to /projects/:id.
  await page.getByRole('link', { name: projectName }).click()
  await expect(page.getByTestId('project-detail-page')).toBeVisible()
  await expect(page.getByRole('heading', { level: 1 })).toHaveText(projectName)
  await expect(page.getByTestId('project-detail-gradient')).toHaveAttribute(
    'data-gradient-seed',
    seed ?? '',
  )

  // Delete requires exact project name.
  await page.goto(server.url)
  await page.getByTestId('project-card-menu').click()
  await page.getByRole('menuitem', { name: 'Delete' }).click()

  const deleteDialog = page.getByTestId('delete-project-dialog')
  await expect(deleteDialog).toBeVisible()
  const deleteSubmit = page.getByTestId('delete-project-submit')
  await expect(deleteSubmit).toBeDisabled()

  const confirmInput = page.getByTestId('delete-project-confirm-input')
  await confirmInput.fill('wrong name')
  await expect(deleteSubmit).toBeDisabled()

  await confirmInput.fill(projectName)
  await expect(deleteSubmit).toBeEnabled()

  await deleteSubmit.click()
  await expect(deleteDialog).toHaveCount(0)
  await expect(page.getByTestId('projects-empty')).toBeVisible()

  await page.reload()
  await expect(page.getByTestId('projects-empty')).toBeVisible()
  expect(errors).toEqual([])
})

test('unknown or invalid project IDs show 404', async ({ page }) => {
  server = await startServer()
  await signIn(page, server.url)

  await page.goto(`${server.url}/projects/0195f0c0-0000-7000-8000-999999999999`)
  await expect(page.getByTestId('not-found-page')).toBeVisible()
  await page.goto(`${server.url}/projects/not-a-uuid`)
  await expect(page.getByTestId('not-found-page')).toBeVisible()
})

for (const theme of ['light', 'dark'] as const) {
  test(`projects page and dialogs pass axe in ${theme} theme`, async ({ page }) => {
    server = await startServer()
    await page.emulateMedia({ reducedMotion: 'reduce', colorScheme: theme })
    await signIn(page, server.url)

    await page.goto(server.url)
    await expect(page.getByTestId('projects-empty')).toBeVisible()
    await expectAccessible(page, `${theme} empty projects page`)

    await page.getByTestId('projects-empty-create-button').click()
    await expect(page.getByTestId('create-project-dialog')).toBeVisible()
    await expectAccessible(page, `${theme} create project dialog`, '[role="dialog"]')

    const projectName = await page.getByTestId('create-project-name').inputValue()
    await page.getByTestId('create-project-submit').click()
    await expect(page.getByTestId('projects-grid')).toBeVisible()
    await expectAccessible(page, `${theme} populated projects page`)

    await page.getByTestId('project-card-menu').click()
    await page.getByRole('menuitem', { name: 'Delete' }).click()
    await expect(page.getByTestId('delete-project-dialog')).toBeVisible()
    await expectAccessible(page, `${theme} delete project dialog`, '[role="dialog"]')
    await page.getByTestId('delete-project-confirm-input').fill(projectName)
    await page.getByTestId('delete-project-submit').click()
    await expect(page.getByTestId('projects-empty')).toBeVisible()
  })
}
