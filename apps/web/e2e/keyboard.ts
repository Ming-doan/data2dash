import { expect, type Locator, type Page } from '@playwright/test'

/** Moves the focus to the element the way a keyboard user does, so `:focus-visible` applies. */
export async function tabTo(page: Page, target: Locator) {
  await target.focus()
  await page.keyboard.press('Shift+Tab')
  await page.keyboard.press('Tab')
  await expect(target).toBeFocused()
}
