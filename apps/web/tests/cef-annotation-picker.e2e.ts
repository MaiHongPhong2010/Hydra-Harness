import { readFile } from 'node:fs/promises'
import { chromium } from 'playwright'
import { expect, it } from 'vitest'

it('selects an embedded frame and draws across it without activating its page', async () => {
  const source = await readFile(new URL('../../../packages/experimental/browser-lab/cef-worker/src/browser/annotation.js', import.meta.url), 'utf8')
  const browser = await chromium.launch()
  try {
    const page = await browser.newPage()
    await page.route('http://outer.test/', route => route.fulfill({
      contentType: 'text/html',
      body: `<button style="position:fixed;left:0;top:0;width:100px;height:100px">Other element</button>
        <iframe title="Embedded target" src="http://child.test/" style="position:fixed;left:150px;top:120px;width:360px;height:240px;border:0"></iframe>`,
    }))
    await page.route('http://child.test/', route => route.fulfill({
      contentType: 'text/html',
      body: '<button style="width:100%;height:200px" onclick="document.querySelector(\'output\').value++">Site action</button><output>0</output>',
    }))
    await page.goto('http://outer.test/')
    const frame = page.frameLocator('iframe')
    const box = await frame.getByRole('button', { name: 'Site action' }).boundingBox()
    expect(box).not.toBeNull()
    const x = box!.x + 30
    const y = box!.y + 30
    const quick = (point: { x: number; y: number; embedded: boolean }) => page.evaluate(`(${source})(2, ${JSON.stringify(point)})`)
    await expect(quick({ x, y, embedded: true })).resolves.toMatchObject({ kind: 'browser-element', preview: '<iframe>Embedded target' })
    await expect(quick({ x: 30, y: 30, embedded: true })).resolves.toBeNull()
    await expect(quick({ x: 30, y: 30, embedded: false })).resolves.toMatchObject({ preview: '<button>Other element' })
    const begin = async () => {
      const result = page.evaluate(`(${source})(1, null)`)
      await page.locator('html > div').waitFor()
      return { result }
    }

    const element = await begin()
    await page.mouse.click(x, y)
    expect(await frame.locator('output').textContent()).toBe('0')
    expect(await element.result).toMatchObject({ kind: 'browser-element', preview: '<iframe>Embedded target' })

    const region = await begin()
    await page.mouse.move(x, y)
    await page.mouse.down()
    await page.mouse.move(x + 60, y + 40)
    await page.mouse.up()
    expect(await region.result).toMatchObject({ kind: 'browser-region', rect: { width: 60, height: 40 } })
    expect(await frame.locator('output').textContent()).toBe('0')

    const cancelled = await begin()
    await page.keyboard.press('Escape')
    expect(await cancelled.result).toBeNull()
    await page.mouse.click(x, y)
    expect(await frame.locator('output').textContent()).toBe('1')
  } finally {
    await browser.close()
  }
})
