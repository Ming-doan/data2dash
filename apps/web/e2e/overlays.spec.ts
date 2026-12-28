import { expect, test } from '@playwright/test'
import { openFixture } from './fixture'
import { type RunningServer, startViteDevServer } from './server'

let server: RunningServer

test.beforeAll(async () => {
  server = await startViteDevServer()
})

test.afterAll(async () => {
  await server.stop()
})

for (const [item, field] of [
  ['Rename', 'New name'],
  ['Details', 'Note'],
] as const) {
  test(`an overlay opened from a menu takes the focus and gives it back (${item})`, async ({
    page,
  }) => {
    await openFixture(page, server.url, 'overlays')
    const trigger = page.getByTestId('actions')
    for (const open of ['keyboard', 'mouse'] as const) {
      if (open === 'keyboard') {
        await trigger.focus()
        await page.keyboard.press('Enter')
        await expect(page.getByRole('menuitem', { name: 'Rename' })).toBeFocused()
        if (item === 'Details') await page.keyboard.press('ArrowDown')
        await page.keyboard.press('Enter')
      } else {
        await trigger.click()
        await page.getByRole('menuitem', { name: item }).click()
      }
      const input = page.getByRole('dialog').getByRole('textbox', { name: field })
      await expect(input).toBeFocused()
      // The menu returns its focus a moment after it closes. It must not take it from here.
      await page.waitForTimeout(400)
      await expect(input).toBeFocused()
      await page.keyboard.type('x')
      await expect(input).toHaveValue('x')
      await page.keyboard.press('Escape')
      await expect(page.getByRole('dialog')).toHaveCount(0)
      await expect(trigger).toBeFocused()
    }
  })
}

for (const [name, trigger] of [
  ['menu', 'corner-menu'],
  ['select', 'corner-select'],
] as const) {
  for (const motion of ['no-preference', 'reduce'] as const) {
    test(`a very short click on a ${name} at the page corner picks nothing (${motion})`, async ({
      page,
    }) => {
      await openFixture(page, server.url, 'overlays')
      await page.emulateMedia({ reducedMotion: motion })
      const box = await page.getByTestId(trigger).boundingBox()
      if (!box) throw new Error('no trigger')
      const popup = page.getByRole(name === 'menu' ? 'menu' : 'listbox')
      for (let press = 0; press < 12; press++) {
        // Where the popup lies before it is placed.
        await page.mouse.click(box.x + 8, box.y + box.height / 2)
        await expect(popup).toBeVisible()
        await page.keyboard.press('Escape')
        await expect(popup).toHaveCount(0)
      }
      await expect(page.getByTestId('ran')).toHaveText('0')
    })
  }
}
