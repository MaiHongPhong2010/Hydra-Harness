// The artwork stays independent of the workspace palette.
import { chromium } from 'playwright'
import { expect, it } from 'vitest'
import { launchWebScaffold } from './scaffold.ts'
import { newEnglishPage } from './support.ts'

it('animates vector logos on hover and keeps them still with reduced motion', async () => {
  const scaffold = await launchWebScaffold()
  try {
    const browser = await chromium.launch()
    try {
      const page = await newEnglishPage(browser)
      await page.emulateMedia({ reducedMotion: 'no-preference' })
      await page.goto(scaffold.baseUrl, { waitUntil: 'load' })
      const marks = page.locator('svg[viewBox="0 0 256 256"]')
      await marks.first().waitFor({ state: 'visible' })
      expect(await marks.count()).toBe(2)
      const readInks = () => marks.first().locator('path').evaluateAll(paths => paths.map(path => getComputedStyle(path).fill))
      const inks = await readInks()
      expect(inks).toHaveLength(7)
      for (const colorScheme of ['light', 'dark'] as const) {
        await page.emulateMedia({ colorScheme })
        await expect.poll(() => page.evaluate(() => {
          const probe = document.createElement('span')
          probe.style.backgroundColor = 'var(--dsw-alias-button-primary-fill)'
          probe.style.color = 'var(--dsw-alias-label-primary-foreground)'
          probe.style.borderColor = 'var(--dsw-alias-bg-base)'
          document.body.append(probe)
          const style = getComputedStyle(probe)
          const palette = [style.backgroundColor, style.color, style.borderTopColor]
          probe.remove()
          return palette
        })).toEqual(colorScheme === 'light'
          ? ['rgb(0, 150, 232)', 'rgb(255, 255, 255)', 'rgb(247, 247, 245)']
          : ['rgb(0, 150, 232)', 'rgb(23, 23, 22)', 'rgb(23, 23, 22)'])
        expect(await readInks()).toEqual(inks)
      }
      await page.emulateMedia({ colorScheme: 'light' })
      for (const mark of await marks.all()) {
        expect(await mark.locator('image').count()).toBe(0)
        const still = await mark.screenshot()
        await mark.hover()
        const frame = await mark.screenshot()
        await expect.poll(async () => await mark.screenshot(), { timeout: 5_000 }).not.toEqual(frame)
        await page.mouse.move(1600, 900)
        await expect.poll(async () => await mark.screenshot()).toEqual(still)
      }
      await page.emulateMedia({ reducedMotion: 'reduce' })
      for (const mark of await marks.all()) {
        const still = await mark.screenshot()
        await mark.hover()
        expect(await mark.locator('g').evaluate(group => getComputedStyle(group).animationName)).toBe('none')
        expect(await mark.screenshot()).toEqual(still)
        await page.mouse.move(1600, 900)
      }
    } finally {
      await browser.close()
    }
  } finally {
    await scaffold.close()
  }
})
