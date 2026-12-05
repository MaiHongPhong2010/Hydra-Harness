// Chromium protocol evidence; paired WebView2 acceptance remains a separate native check.
import assert from 'node:assert/strict'
import { test } from 'node:test'

test('one background viewport resizes independently, maps bounded PNG pixels to CSS and restores native dimensions', {
  skip: !process.env.HYDRA_TEST_PLAYWRIGHT_MODULE,
}, async () => {
  const { chromium } = await import(process.env.HYDRA_TEST_PLAYWRIGHT_MODULE)
  const browser = await chromium.launch({ headless: true })
  try {
    const page = await browser.newPage({ viewport: { width: 800, height: 600 } })
    await page.setContent('<style>body{margin:0;overflow:hidden}canvas{position:absolute;left:1200px;top:600px;width:60px;height:60px;background:blue}@media(min-width:1500px){body{background:lime}}</style><canvas></canvas><script>window.receipts=[];document.querySelector("canvas").onclick=e=>receipts.push({trusted:e.isTrusted,x:e.clientX,y:e.clientY});</script>')
    const personal = await browser.newPage({ viewport: { width: 640, height: 480 } })
    await personal.setContent('<p>Personal page</p>')
    await personal.bringToFront()
    const session = await page.context().newCDPSession(page)
    await session.send('Emulation.setDeviceMetricsOverride', { width: 1600, height: 900, deviceScaleFactor: 1, mobile: false })
    assert.deepEqual(await page.evaluate(() => [innerWidth, innerHeight, matchMedia('(min-width:1500px)').matches]), [1600, 900, true])
    const { cssVisualViewport: viewport } = await session.send('Page.getLayoutMetrics')
    const css = { width: viewport.clientWidth, height: viewport.clientHeight }
    assert.deepEqual(css, { width: 1600, height: 900 })
    const { data } = await session.send('Page.captureScreenshot', { format: 'png', captureBeyondViewport: false,
      clip: { x: viewport.pageX, y: viewport.pageY, ...css, scale: 1000 / css.width } })
    const png = Buffer.from(data, 'base64')
    const image = { width: png.readUInt32BE(16), height: png.readUInt32BE(20) }
    assert.equal(image.width, 1000)
    assert.ok(image.height >= 562 && image.height <= 563)
    const pngPoint = { x: 1230 * image.width / css.width, y: 630 * image.height / css.height }
    const cssPoint = { x: pngPoint.x * css.width / image.width, y: pngPoint.y * css.height / image.height }
    await session.send('Emulation.setFocusEmulationEnabled', { enabled: true })
    for (const [type, buttons] of [['mouseMoved', 0], ['mousePressed', 1], ['mouseReleased', 0]]) {
      await session.send('Input.dispatchMouseEvent', { type, ...cssPoint, button: type === 'mouseMoved' ? 'none' : 'left', buttons, clickCount: 1 })
    }
    await session.send('Emulation.setFocusEmulationEnabled', { enabled: false })
    assert.deepEqual(await page.evaluate(() => receipts), [{ trusted: true, x: 1230, y: 630 }])
    assert.deepEqual(await personal.evaluate(() => [innerWidth, innerHeight, document.hasFocus(), document.body.innerText]), [640, 480, true, 'Personal page'])
    const clear = async () => {
      await session.send('Emulation.clearDeviceMetricsOverride')
      // A background renderer can apply the restored layout after CDP acknowledges the clear.
      await page.waitForFunction(() => innerWidth === 800 && innerHeight === 600, undefined, { polling: 50, timeout: 2000 })
    }
    await clear()
    await session.send('Emulation.setDeviceMetricsOverride', { width: 360, height: 640, deviceScaleFactor: 1, mobile: false })
    assert.deepEqual(await page.evaluate(() => [innerWidth, innerHeight]), [360, 640])
    await clear()
  } finally { await browser.close() }
})
